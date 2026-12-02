//! Run the selected checks inside the queue's owned process tree.

pub(super) mod report;
mod schedule;

use super::super::queue;
use super::probe::Observation;
use super::{Kind, cache, header, pick::Pick};
use crate::frame::emit::Printed;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_git::Repo;
use fast_gate_lint::{Control, Mode, ReportBudget, Tool, Unit};
use fast_gate_process::process::capture::{CompilerCpu, Session};
use fast_gate_process::process::owned::WorkPhase;
use fast_gate_queue::launch::{Interrupt, StartWait};
use fast_gate_queue::{
    Ask, Class, Ended, Finished, Launch, Lease, Priority, Queue, Request, RunId, Wait,
};
pub(super) use report::publish;
use serde::Serialize;
use std::time::Instant;

const NATIVE_BYTES: usize = 8 * 1024 * 1024;
const NATIVE_FINDINGS: usize = 20_000;

#[derive(Default, Serialize)]
pub(super) struct Timing {
    queue_wait_ms: u64,
    worker_start_ms: u64,
    worker_plan_ms: u64,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    ctx: &Ctx<'_>,
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    observed: &Observation,
    seal: &str,
    cache_enabled: bool,
) -> Result<(Outcome, Timing), Failure> {
    let home = fast_gate_home::Home::open(&fast_gate_home::locate()?)?;
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?))?;
    let (mut queue, mut warnings) = queue::open_for(&home)?;
    warnings.extend(home.warnings().iter().cloned());
    let (cap, checkout_cap) = queue::project::caps(&queue, loaded, &mut warnings)?;
    match queue.enclosing_for_run(ctx.run_worker.is_some())? {
        Some(lease) => {
            lease.verify_share(project.as_str(), &repo.top, cap, checkout_cap)?;
            let cache = cache::Cache::new(
                loaded,
                observed,
                repo,
                cache::open(&home, &project, cache_enabled),
                lease.run().to_string(),
            );
            let report = check(
                ctx.json, reference, loaded, pick, observed, &lease, &home, &project, cache,
            )?
            .diagnostics(loaded.warnings.iter().cloned())
            .diagnostics(warnings);
            Ok((report, Timing::default()))
        }
        None if ctx.run_worker.is_some() => Err(fault(format!(
            "the {} worker has no verified lease",
            pick.kind.name()
        ))),
        None => {
            let budget = queue.limits.budget(&queue.machine()?)?;
            let limit = cap.strictest(checkout_cap).resolved(&budget);
            let cold = pick
                .kind
                .initial_memory()
                .min(limit.memory.unwrap_or(u64::MAX));
            let memory = queue.cold_memory_for_run(cold)?;
            let jobs = pick.jobs(loaded);
            let threads_max = queue.child_thread_share().map_or(u32::MAX, |share| {
                nested_threads_max(jobs.iter().map(|job| job.unit), share)
            });
            if threads_max < 4 && matches!(jobs.as_slice(), [job] if job.unit.tool == Tool::Tsc) {
                queue.enable_compiler_loan();
            }
            let request = Request {
                run: RunId::generate(),
                project: project.as_str().to_owned(),
                worktree: repo.top.clone(),
                target: pick.kind.name().to_owned(),
                class: Class::Edit,
                priority: Priority::Normal,
                cap,
                checkout_cap,
                ask: Ask {
                    threads_min: 1,
                    threads_max,
                    memory,
                    temp: None,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
            };
            let wait = jobs
                .iter()
                .map(|job| job.limit)
                .min()
                .unwrap_or(fast_gate_config::DEFAULT_TIMEOUT);
            let plan = [seal]
                .into_iter()
                .chain(cache_enabled.then_some(cache::ENABLED))
                .collect::<Vec<_>>();
            let (report, receipt, timing) =
                start(ctx, reference, pick, &queue, request, wait, &plan)?;
            observed
                .receipts
                .add(receipt.live)
                .map_err(|_| super::probe::drift("native check receipts could not be combined"))?;
            observed.cache_records.replace(receipt.cache);
            Ok((report, timing))
        }
    }
}

fn nested_threads_max<'a>(units: impl IntoIterator<Item = &'a Unit>, share: u32) -> u32 {
    let mut lanes = 0_u32;
    for unit in units {
        let width = match unit.tool {
            // A child's grant stays held through retirement. Leave room for peers even
            // when the first typechecker reaches admission before they do.
            Tool::Tsc | Tool::Ty => share.clamp(1, 4),
            Tool::Mypy => 1,
            // These tools can use additional threads for file work.
            Tool::Oxlint | Tool::Oxfmt | Tool::Ruff => return u32::MAX,
        };
        lanes = lanes.max(width);
    }
    lanes.max(1)
}

#[allow(clippy::too_many_arguments)]
fn check(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
    observed: &Observation,
    lease: &Lease,
    home: &fast_gate_home::Home,
    project: &fast_gate_home::ProjectId,
    mut cache: cache::Cache<'_>,
) -> Result<Outcome, Failure> {
    let register = |path: &std::path::Path| lease.register_scratch(path).map_err(|d| d.cause);
    let serial = pick.short_capture_batch();
    let session = if serial {
        lease.verify_capture_scope()?;
        Session::in_lease_tree(register)
    } else {
        let slice = lease.enclosing_slice()?;
        Session::under(slice.as_deref(), register)
    }
    .map_err(|error| {
        fault(format!(
            "the {} supervisor could not start: {error:?}",
            pick.kind.name()
        ))
    })?;
    let check = lease.capture_check(serial);
    let work_check = |phase, deadline, allow: &mut dyn FnMut() -> fast_gate_diag::Result<()>| {
        check(phase == WorkPhase::Preflight, deadline, allow)
    };
    let compiler = lease.compiler_cpu();
    let report_budget = ReportBudget::new(NATIVE_BYTES, NATIVE_FINDINGS);
    let threads = lease.threads() as usize;
    let ctx = fast_gate_lint::Ctx {
        root: &loaded.root,
        project_files: &pick.files,
        tracked_files: &pick.tracked,
        mode: Mode::Check,
        threads,
        limit: fast_gate_config::DEFAULT_TIMEOUT,
        control: Control {
            session: Some(&session),
            before_child: Some(&work_check),
            compiler_cpu: compiler.as_ref().map(|cpu| cpu as &dyn CompilerCpu),
            report_budget: Some(&report_budget),
            inherit_affinity: lease.is_child_allocation(),
            publication_baseline: Some(observed.baseline()),
            receipts: Some(&observed.receipts),
        },
    };
    observed
        .receipts
        .start_scan(&loaded.root, threads)
        .map_err(|_| super::probe::drift("the native input scan could not be started"))?;
    let (results, skipped, warnings) = schedule::run(
        &pick.jobs(loaded),
        ctx,
        home,
        project,
        &loaded.root.to_string_lossy(),
        &mut cache,
    );
    observed.cache_records.replace(cache.batch.records);
    let report = super::outcome(
        json,
        reference,
        loaded,
        pick,
        &results,
        &skipped,
        &cache.batch.notes,
    )
    .diagnostics(warnings)
    .diagnostics(compiler.iter().flat_map(|loan| loan.take_warnings()));
    let report = report
        .field("lease", lease.run().to_string())
        .field("threads", lease.threads())
        .field("memory_bytes", lease.memory());
    Ok(report)
}

fn start(
    ctx: &Ctx<'_>,
    reference: &str,
    pick: &Pick,
    queue: &Queue,
    mut request: Request,
    wait: std::time::Duration,
    plan: &[&str],
) -> Result<(Outcome, report::Evidence, Timing), Failure> {
    let warnings = queue
        .fit_default_memory(&mut request)
        .map_err(queue_fault)?;
    let (run, target) = (request.run.clone(), request.target.clone());
    let waiting = Instant::now();
    let mut lease = queue
        .admit(
            request,
            Wait::Until(StartWait::deadline_after(wait)?),
            &mut |verdict| {
                ctx.admission.observe(&run, &target, verdict);
            },
        )
        .map_err(queue_fault)?;
    let mut timing = Timing {
        queue_wait_ms: cache::elapsed(waiting),
        ..Timing::default()
    };
    let mut stdout = report::Capture::new(report::LIMIT)?;
    let mut stderr = report::Capture::new(report::LIMIT)?;
    let out = stdout.writer()?;
    let err = stderr.writer()?;
    let args = crate::frame::worker_args(plan).map_err(report_fault)?;
    let interrupt = Interrupt::catch().map_err(report_fault)?;
    let starting = Instant::now();
    let launch = lease.launch_observed(&args, StartWait::For(wait), &interrupt, |cmd| {
        cmd.stdout(out).stderr(err);
    });
    timing.worker_start_ms = cache::elapsed(starting);
    let finished = launch.and_then(|launch| match launch {
        Launch::Started(started) => started.wait_observed(&interrupt, |_| {}).map(Some),
        Launch::Cancelled => Ok(None),
    });
    let kind = pick.kind;
    if interrupt.requested() {
        let when = match &finished {
            Ok(None)
            | Ok(Some(Finished {
                ended: Ended::Cancelled(None),
                ..
            })) => " before the check started",
            _ => "",
        };
        let mut outcome = super::comparison(kind, reference, Some(&pick.base), "")
            .exit(Exit::Interrupted)
            .diagnostics(warnings)
            .diagnostic(Diagnostic::error(
                &code::CANCELLED,
                format!("{} was interrupted{when}", kind.name()),
            ));
        if let Err(fault) = finished {
            outcome = outcome.diagnostic((*fault).note("retirement was not proved"));
        }
        return Ok((outcome, Default::default(), timing));
    }
    let finished = finished?.ok_or_else(|| {
        Diagnostic::error(
            &code::CANCELLED,
            format!("{} was cancelled before it started", kind.name()),
        )
    })?;
    let exit = worker_exit(kind, finished)?;
    let (printed, receipt) = report::open_provisional(exit, stdout.read()?, stderr.read()?)?;
    timing.worker_plan_ms = receipt.plan_ms;
    relay(
        pick.kind,
        ctx.json,
        reference,
        &pick.base,
        printed,
        warnings.as_slice(),
    )
    .map(|printed| (Outcome::supervised(printed), receipt, timing))
}

fn worker_exit(kind: Kind, finished: Finished) -> Result<u8, Failure> {
    match finished.ended {
        Ended::Exited(status) if finished.left == 0 => status
            .code()
            .and_then(|n| u8::try_from(n).ok())
            .ok_or_else(|| fault(format!("the {} worker ended with {status}", kind.name()))),
        Ended::Exited(_) => Err(fault(format!(
            "the {} worker left processes that had to be stopped",
            kind.name()
        ))),
        Ended::Cancelled(_) => Err(Diagnostic::error(
            &code::CANCELLED,
            format!("{} was cancelled", kind.name()),
        )
        .into()),
        Ended::NotRun(why) => Err(fault(why)),
        Ended::Retired(why) => Err(Diagnostic::error(&code::FLOOR_BROKEN, why).into()),
    }
}

fn relay(
    kind: Kind,
    json: bool,
    reference: &str,
    base: &str,
    mut printed: Printed,
    warnings: &[Diagnostic],
) -> Result<Printed, Failure> {
    if !json {
        let header = header(kind, reference, base);
        if !printed.stdout.starts_with(&header) {
            return Err(fault(format!(
                "the {} worker supplied no report for the admitted base",
                kind.name()
            )));
        }
        append_text_warnings(&mut printed, warnings)?;
        return Ok(printed);
    }
    let mut doc: serde_json::Value = serde_json::from_str(&printed.stdout).map_err(report_fault)?;
    if doc["command"] != kind.name()
        || doc["base_ref"] != reference
        || doc["base"] != base
        || doc["exit_code"] != printed.exit
        || doc["ok"] != (printed.exit == 0)
        || !printed.stderr.is_empty()
    {
        return Err(fault(format!(
            "the {} worker's report contradicts the admitted base or the exit",
            kind.name()
        )));
    }
    append_json_warnings(&mut doc, &mut printed, warnings)?;
    Ok(printed)
}

pub(super) fn details(
    mut outcome: Outcome,
    json: bool,
    warnings: Vec<Diagnostic>,
    timing: super::Timing,
) -> Result<Outcome, Failure> {
    let Some(printed) = outcome.supervised_output() else {
        return Ok(outcome.field("timing", timing).diagnostics(warnings));
    };
    if json {
        let mut doc: serde_json::Value =
            serde_json::from_str(&printed.stdout).map_err(report_fault)?;
        doc["timing"] = serde_json::to_value(timing).map_err(report_fault)?;
        append_json_warnings(&mut doc, printed, &warnings)?;
        if warnings.is_empty() {
            printed.stdout = crate::frame::emit::bounded_json(&doc, report::LIMIT)
                .map_err(|_| report::too_large())?;
        }
    } else {
        append_text_warnings(printed, &warnings)?;
    }
    Ok(outcome)
}

fn append_text_warnings(printed: &mut Printed, warnings: &[Diagnostic]) -> Result<(), Failure> {
    for warning in warnings {
        let text = fast_gate_diag::render::text(warning);
        if printed.stderr.len().saturating_add(text.len()) >= report::LIMIT {
            return Err(report::too_large().into());
        }
        printed.stderr.push_str(&text);
    }
    Ok(())
}

fn append_json_warnings(
    doc: &mut serde_json::Value,
    printed: &mut Printed,
    warnings: &[Diagnostic],
) -> Result<(), Failure> {
    if !warnings.is_empty() {
        let diagnostics = doc["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the native check worker's report has no diagnostics"))?;
        for warning in warnings {
            diagnostics.push(
                serde_json::to_value(fast_gate_diag::render::json(warning))
                    .map_err(report_fault)?,
            );
        }
        printed.stdout = crate::frame::emit::bounded_json(doc, report::LIMIT)
            .map_err(|_| report::too_large())?;
    }
    Ok(())
}

fn queue_fault(d: Box<Diagnostic>) -> Failure {
    if d.exit_code() == 3 {
        d.into()
    } else {
        fault(d.cause)
    }
}

fn report_fault(error: impl std::fmt::Display) -> Failure {
    fault(format!(
        "could not relay the native check worker's report: {error}"
    ))
}

fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).into()
}

#[cfg(test)]
mod width_tests {
    use super::*;

    fn unit(tool: Tool, root: &str) -> Unit {
        Unit {
            name: tool.name().into(),
            tool,
            root: root.into(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: String::new(),
            project_file: None,
            args: Vec::new(),
        }
    }

    #[test]
    fn nested_typescript_units_use_up_to_four_checkers_from_the_peer_share() {
        let typescript = unit(Tool::Tsc, "web");
        let another = unit(Tool::Tsc, "services");
        let python = unit(Tool::Mypy, "python");
        for (share, checkers) in [(1, 1), (2, 2), (3, 3), (4, 4), (8, 4)] {
            assert_eq!(nested_threads_max([&typescript], share), checkers);
            assert_eq!(
                nested_threads_max([&typescript, &another, &python], share),
                checkers
            );
        }
    }

    #[test]
    fn parallel_native_tools_can_use_the_available_parent_share() {
        for tool in [Tool::Oxlint, Tool::Oxfmt, Tool::Ruff] {
            assert_eq!(nested_threads_max([&unit(tool, "")], 1), u32::MAX);
        }
    }
}
