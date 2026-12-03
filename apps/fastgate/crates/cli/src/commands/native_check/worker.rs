//! Run the selected checks inside the queue's owned process tree.

pub(super) mod report;
pub(super) mod schedule;

use super::super::queue;
use super::probe::Observation;
use super::{Kind, cache, header, pick::Pick, shadow};
use crate::frame::emit::Printed;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_git::Repo;
use fastgate_lint::{Control, Mode, ReportBudget, Tool, Unit};
use fastgate_process::process::capture::{CompilerCpu, Session};
use fastgate_process::process::owned::WorkPhase;
use fastgate_queue::launch::{Interrupt, StartWait};
use fastgate_queue::{
    Ask, Class, Ended, Finished, Launch, Lease, Priority, Queue, Request, RunId, Wait,
};
pub(super) use report::publish;

const NATIVE_BYTES: usize = 8 * 1024 * 1024;
const NATIVE_FINDINGS: usize = 20_000;

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    ctx: &Ctx<'_>,
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    observed: &Observation,
    seal: &str,
    access: cache::Access,
    confirm: impl FnOnce() -> Result<(), Failure>,
) -> Result<Outcome, Failure> {
    let home = fastgate_home::Home::open(&fastgate_home::locate()?)?;
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?))?;
    let (mut queue, mut warnings) = queue::open_for(&home)?;
    warnings.extend(home.warnings().iter().cloned());
    let (cap, checkout_cap) = queue::project::caps(&queue, loaded, &mut warnings)?;
    match queue.enclosing_for_run(ctx.run_worker.is_some())? {
        Some(lease) => {
            lease.verify_share(project.as_str(), &repo.top, cap, checkout_cap)?;
            Ok(check(
                ctx.json,
                reference,
                loaded,
                repo,
                pick,
                observed,
                &lease,
                &home,
                &project,
                (access == cache::Access::Ordinary).into(),
                access == cache::Access::Shadow,
                confirm,
            )?
            .diagnostics(loaded.warnings.iter().cloned())
            .diagnostics(warnings))
        }
        None if ctx.run_worker.is_some() => Err(fault(format!(
            "the {} worker has no verified lease",
            pick.kind.name()
        ))),
        None => {
            let budget = queue.limits.budget(&queue.machine()?)?;
            let limit = cap.strictest(checkout_cap).resolved(&budget);
            let jobs = pick.jobs(loaded);
            let has_clippy = jobs.iter().any(|job| job.unit.tool == Tool::Clippy);
            let planned = if has_clippy {
                Kind::Typecheck
            } else {
                pick.kind
            };
            let initial = planned.initial_memory();
            let estimate = if queue.child_memory_budget().is_none() {
                queue::fixture_memory(&queue, "FG_TEST_NATIVE_MEMORY_MIB", initial)
            } else {
                initial
            };
            let memory =
                queue.cold_memory_for_run(estimate.min(limit.memory.unwrap_or(u64::MAX)))?;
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
                .unwrap_or(fastgate_config::DEFAULT_TIMEOUT);
            let plan = [seal]
                .into_iter()
                .chain(access.binding())
                .collect::<Vec<_>>();
            let (report, receipt) = start(ctx, reference, pick, &queue, request, wait, &plan)?;
            observed
                .receipts
                .add(receipt.live)
                .map_err(|_| super::probe::drift("native check receipts could not be combined"))?;
            observed.cache_records.replace(receipt.cache);
            observed.fifo.set(receipt.fifo);
            Ok(report)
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
            Tool::Oxlint | Tool::Oxfmt | Tool::Ruff | Tool::Clippy => return u32::MAX,
            Tool::Rustfmt => 1,
        };
        lanes = lanes.max(width);
    }
    lanes.max(1)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    observed: &Observation,
    lease: &Lease,
    home: &fastgate_home::Home,
    project: &fastgate_home::ProjectId,
    reuse: cache::Reuse,
    tree: bool,
    confirm: impl FnOnce() -> Result<(), Failure>,
) -> Result<Outcome, Failure> {
    let register = |path: &std::path::Path| lease.register_scratch(path).map_err(|d| d.cause);
    let jobs = pick.jobs(loaded);
    let serial = pick.short_capture_batch(&jobs);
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
    let work_check = |phase, deadline, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        check(phase == WorkPhase::Preflight, deadline, allow)
    };
    let compiler = lease.compiler_cpu();
    let report_budget = ReportBudget::new(NATIVE_BYTES, NATIVE_FINDINGS);
    let threads = lease.threads() as usize;
    let ctx = fastgate_lint::Ctx {
        root: &loaded.root,
        project_files: &pick.files,
        tracked_files: &pick.tracked,
        mode: Mode::Check,
        threads,
        limit: fastgate_config::DEFAULT_TIMEOUT,
        control: Control {
            project: Some(project),
            session: Some(&session),
            before_child: Some(&work_check),
            compiler_cpu: compiler.as_ref().map(|cpu| cpu as &dyn CompilerCpu),
            report_budget: Some(&report_budget),
            inherit_affinity: lease.is_child_allocation(),
            publication_baseline: Some(observed.baseline()),
            receipts: Some(&observed.receipts),
            cache_runtime: None,
            recording: None,
        },
    };
    observed
        .receipts
        .start_scan(&loaded.root, threads)
        .map_err(|_| super::probe::drift("the native input scan could not be started"))?;
    let mut cache = cache::Cache::new(
        loaded,
        observed,
        repo,
        (pick, &jobs),
        (home, project),
        reuse,
        lease.run().to_string(),
    );
    let shadow = shadow::Run::new(loaded, home, project, lease.run(), pick.kind);
    let (results, skipped, warnings, fifo) = shadow::schedule(
        shadow.as_ref(),
        &jobs,
        ctx,
        &mut cache,
        shadow::Scope {
            loaded,
            pick,
            home,
            project,
            lease,
            tree,
        },
        || {
            confirm()?;
            observed
                .receipts
                .verify_publication()
                .map_err(|why| super::probe::drift(why.to_string()))
        },
    )?;
    observed.cache_records.replace(cache.batch.records);
    observed.fifo.set(fifo);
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
) -> Result<(Outcome, report::Evidence), Failure> {
    let warnings = queue
        .fit_default_memory(&mut request)
        .map_err(queue_fault)?;
    let (run, target) = (request.run.clone(), request.target.clone());
    let mut lease = queue
        .admit(
            request,
            Wait::Until(StartWait::deadline_after(wait)?),
            &mut |verdict| {
                ctx.admission.observe(&run, &target, verdict);
            },
        )
        .map_err(queue_fault)?;
    let mut stdout = report::Capture::new(report::LIMIT)?;
    let mut stderr = report::Capture::new(report::LIMIT)?;
    let out = stdout.writer()?;
    let err = stderr.writer()?;
    let args = crate::frame::worker_args(plan).map_err(report_fault)?;
    let interrupt = Interrupt::catch().map_err(report_fault)?;
    let finished = lease
        .launch_observed(&args, StartWait::For(wait), &interrupt, |cmd| {
            cmd.stdout(out).stderr(err);
        })
        .and_then(|launch| match launch {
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
        return Ok((outcome, Default::default()));
    }
    let finished = finished?.ok_or_else(|| {
        Diagnostic::error(
            &code::CANCELLED,
            format!("{} was cancelled before it started", kind.name()),
        )
    })?;
    let exit = worker_exit(kind, finished)?;
    let (printed, receipt) = report::open_provisional(exit, stdout.read()?, stderr.read()?)?;
    relay(
        pick.kind,
        ctx.json,
        reference,
        &pick.base,
        printed,
        warnings.as_slice(),
    )
    .map(|printed| (Outcome::supervised(printed), receipt))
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

pub(super) fn warnings(
    mut outcome: Outcome,
    json: bool,
    warnings: Vec<Diagnostic>,
) -> Result<Outcome, Failure> {
    if warnings.is_empty() {
        return Ok(outcome);
    }
    let Some(printed) = outcome.supervised_output() else {
        return Ok(outcome.diagnostics(warnings));
    };
    if json {
        let mut doc = serde_json::from_str(&printed.stdout).map_err(report_fault)?;
        append_json_warnings(&mut doc, printed, &warnings)?;
    } else {
        append_text_warnings(printed, &warnings)?;
    }
    Ok(outcome)
}

fn append_text_warnings(printed: &mut Printed, warnings: &[Diagnostic]) -> Result<(), Failure> {
    for warning in warnings {
        let text = fastgate_diag::render::text(warning);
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
                serde_json::to_value(fastgate_diag::render::json(warning)).map_err(report_fault)?,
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
