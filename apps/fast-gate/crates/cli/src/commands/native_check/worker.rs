//! Run the selected checks inside the queue's owned process tree.

pub(super) mod report;

use super::super::queue;
use super::probe::Observation;
use super::{Kind, header, pick::Pick};
use crate::frame::emit::Printed;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_git::Repo;
use fast_gate_lint::{
    Control, Mode, ReportBudget, Tool, Unit, inputs::typescript_source, run_jobs,
};
use fast_gate_process::process::capture::Session;
use fast_gate_process::process::owned::WorkPhase;
use fast_gate_queue::launch::{Interrupt, StartWait};
use fast_gate_queue::{
    Ask, Class, Ended, Finished, Launch, Lease, Priority, Queue, Request, RunId, Wait,
};
pub(super) use report::publish;

const NATIVE_BYTES: usize = 8 * 1024 * 1024;
const NATIVE_FINDINGS: usize = 20_000;
const TSC_WIDE_FROM_FILES: usize = 64;
const TSC_WIDE_CHECKERS: u32 = 4;

pub(super) fn run(
    ctx: &Ctx<'_>,
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    observed: &Observation,
    seal: &str,
) -> Result<Outcome, Failure> {
    let home = fast_gate_home::Home::open(&fast_gate_home::locate()?)?;
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?))?;
    let (mut queue, mut warnings) = queue::open_for(&home)?;
    warnings.extend(home.warnings().iter().cloned());
    let (cap, checkout_cap) = queue::project::caps(&queue, loaded, &mut warnings)?;
    match queue.enclosing_for_run(ctx.run_worker.is_some())? {
        Some(lease) => {
            lease.verify_share(project.as_str(), &repo.top, cap, checkout_cap)?;
            Ok(check(ctx.json, reference, loaded, pick, observed, &lease)?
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
            let cold = pick
                .kind
                .initial_memory()
                .min(limit.memory.unwrap_or(u64::MAX));
            let memory = queue.cold_memory_for_run(cold)?;
            let jobs = pick.jobs(loaded);
            let threads_max = if queue.is_nested_child() {
                nested_threads_max(jobs.iter().map(|job| job.unit), &pick.files)
            } else {
                u32::MAX
            };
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
            let (report, receipt) = start(ctx, reference, pick, &queue, request, wait, seal)?;
            observed
                .receipts
                .add(receipt)
                .map_err(|_| super::probe::drift("native check receipts could not be combined"))?;
            Ok(report)
        }
    }
}

fn nested_threads_max<'a>(units: impl IntoIterator<Item = &'a Unit>, files: &[String]) -> u32 {
    let mut lanes = 0_u32;
    for unit in units {
        let width = match unit.tool {
            Tool::Mypy => 1,
            Tool::Tsc => tsc_width(unit, files),
            // These tools can use additional threads for file work.
            Tool::Oxlint | Tool::Oxfmt | Tool::Ruff => return u32::MAX,
        };
        lanes = lanes.saturating_add(width);
    }
    lanes.max(1)
}

fn tsc_width(unit: &Unit, files: &[String]) -> u32 {
    // The already collected inventory is a sizing hint. The native check still
    // verifies the actual tsconfig and dependencies inside the funded worker.
    let wide = files
        .iter()
        .filter_map(|path| unit.from_root(path))
        .filter(|path| typescript_source(std::path::Path::new(path)))
        .nth(TSC_WIDE_FROM_FILES - 1)
        .is_some();
    if wide { TSC_WIDE_CHECKERS } else { 1 }
}

fn check(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
    observed: &Observation,
    lease: &Lease,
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
    let mut results = Vec::new();
    let mut skipped = Vec::new();
    for (picked, result) in pick
        .units
        .iter()
        .zip(run_jobs(&pick.jobs(loaded), ctx, threads))
    {
        match result {
            Some(result) => results.push(result),
            None => skipped.push(picked.name.clone()),
        }
    }
    let mut report = super::outcome(json, reference, loaded, pick, &results, &skipped);
    report = report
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
    seal: &str,
) -> Result<(Outcome, fast_gate_lint::inputs::receipt::FileReceipt), Failure> {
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
    let args = crate::frame::worker_args(&[seal.to_owned()]).map_err(report_fault)?;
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
        for warning in warnings {
            let text = fast_gate_diag::render::text(warning);
            if printed.stderr.len().saturating_add(text.len()) >= report::LIMIT {
                return Err(report::too_large().into());
            }
            printed.stderr.push_str(&text);
        }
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
    if !warnings.is_empty() {
        let diagnostics = doc["diagnostics"].as_array_mut().ok_or_else(|| {
            fault(format!(
                "the {} worker's report has no diagnostics",
                kind.name()
            ))
        })?;
        for warning in warnings {
            diagnostics.push(
                serde_json::to_value(fast_gate_diag::render::json(warning))
                    .map_err(report_fault)?,
            );
        }
        printed.stdout = crate::frame::emit::bounded_json(&doc, report::LIMIT)
            .map_err(|_| report::too_large())?;
    }
    Ok(printed)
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
    fn nested_typechecks_request_one_lane_per_small_unit() {
        let typescript = unit(Tool::Tsc, "web");
        let python = unit(Tool::Mypy, "python");
        let files = ["web/index.ts".into(), "python/main.py".into()];
        assert_eq!(nested_threads_max([&typescript], &files), 1);
        assert_eq!(nested_threads_max([&typescript, &python], &files), 2);
    }

    #[test]
    fn a_larger_selected_typescript_unit_can_ask_for_four_checkers() {
        let unit = unit(Tool::Tsc, "web");
        let mut files: Vec<_> = (0..TSC_WIDE_FROM_FILES - 1)
            .map(|index| format!("web/file-{index}.ts"))
            .collect();
        files.extend(["web-not-this-unit/extra.ts".into(), "web/README.md".into()]);
        assert_eq!(nested_threads_max([&unit], &files), 1);
        files.push("web/one-more.tsx".into());
        assert_eq!(nested_threads_max([&unit], &files), 4);
    }

    #[test]
    fn parallel_native_tools_can_use_the_available_parent_share() {
        for tool in [Tool::Oxlint, Tool::Oxfmt, Tool::Ruff] {
            assert_eq!(nested_threads_max([&unit(tool, "")], &[]), u32::MAX);
        }
    }
}
