//! Run the selected checks inside the queue's owned process tree.

pub(super) mod report;

use super::super::queue;
use super::pick::Pick;
use super::probe::Observation;
use crate::frame::emit::Printed;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_lint::{Control, Mode, ReportBudget, run_jobs};
use fast_gate_process::process::capture::Session;
use fast_gate_process::process::owned::WorkPhase;
use fast_gate_queue::launch::{Interrupt, StartWait};
use fast_gate_queue::{
    Ask, Class, Ended, Finished, Launch, Lease, Priority, Queue, Request, RunId, Wait,
};
pub(super) use report::publish;

const FIRST_MEMORY: u64 = 1 << 30;
const NATIVE_BYTES: usize = 8 * 1024 * 1024;
const NATIVE_FINDINGS: usize = 20_000;

pub(super) fn run(
    ctx: &Ctx<'_>,
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
    observed: &Observation,
    seal: &str,
) -> Result<Outcome, Failure> {
    let (home, project) = crate::runview::home_and_project(loaded)?;
    let (queue, mut warnings) = queue::open_for(&home)?;
    warnings.extend(home.warnings().iter().cloned());
    let (cap, checkout_cap) = queue::project::caps(&queue, loaded, &mut warnings)?;
    let checkout = queue::project::checkout_root(loaded)?;
    match queue.enclosing()? {
        Some(lease) => {
            lease.verify_share(project.as_str(), &checkout, cap, checkout_cap)?;
            Ok(check(ctx.json, reference, loaded, pick, observed, &lease)?
                .diagnostics(loaded.warnings.iter().cloned())
                .diagnostics(warnings))
        }
        None if ctx.run_worker.is_some() => Err(fault("the lint worker has no verified lease")),
        None => {
            let budget = queue.limits.budget(&queue.machine()?)?;
            let limit = cap.strictest(checkout_cap).resolved(&budget);
            let request = Request {
                run: RunId::generate(),
                project: project.as_str().to_owned(),
                worktree: checkout,
                target: "lint".to_owned(),
                class: Class::Edit,
                priority: Priority::Normal,
                cap,
                checkout_cap,
                ask: Ask {
                    threads_min: 1,
                    threads_max: u32::MAX,
                    memory: FIRST_MEMORY.min(limit.memory.unwrap_or(u64::MAX)),
                    temp: None,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
            };
            start(ctx, reference, loaded, pick, &queue, request, seal)
        }
    }
}

fn check(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
    observed: &Observation,
    lease: &Lease,
) -> Result<Outcome, Failure> {
    let slice = lease.enclosing_slice()?;
    let session = Session::under(slice.as_deref(), |path| {
        lease.register_scratch(path).map_err(|d| d.cause)
    })
    .map_err(|error| fault(format!("the lint supervisor could not start: {error:?}")))?;
    let check = lease.work_check();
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
            publication_baseline: Some(observed.baseline()),
        },
    };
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
    loaded: &Loaded,
    pick: &Pick,
    queue: &Queue,
    mut request: Request,
    seal: &str,
) -> Result<Outcome, Failure> {
    let warnings = queue.fit_estimate(&mut request).map_err(queue_fault)?;
    let mut lease = queue
        .admit(request, Wait::yes(), &mut |_| {})
        .map_err(queue_fault)?;
    let mut stdout = report::Capture::new(report::LIMIT)?;
    let mut stderr = report::Capture::new(report::LIMIT)?;
    let out = stdout.writer()?;
    let err = stderr.writer()?;
    let args = crate::frame::worker_args(&[seal.to_owned()]).map_err(report_fault)?;
    let wait = pick
        .jobs(loaded)
        .iter()
        .map(|job| job.limit)
        .min()
        .unwrap_or(fast_gate_config::DEFAULT_TIMEOUT);
    let interrupt = Interrupt::catch().map_err(report_fault)?;
    let finished = lease
        .launch_observed(&args, StartWait::For(wait), &interrupt, |cmd| {
            cmd.stdout(out).stderr(err);
        })
        .and_then(|launch| match launch {
            Launch::Started(started) => started.wait_observed(&interrupt, |_| {}).map(Some),
            Launch::Cancelled => Ok(None),
        });
    if interrupt.requested() {
        let message = match &finished {
            Ok(None)
            | Ok(Some(Finished {
                ended: Ended::Cancelled(None),
                ..
            })) => "lint was interrupted before the check started",
            _ => "lint was interrupted",
        };
        let mut outcome = super::comparison(reference, Some(&pick.base), "")
            .exit(Exit::Interrupted)
            .diagnostics(warnings)
            .diagnostic(Diagnostic::error(&code::CANCELLED, message));
        if let Err(fault) = finished {
            outcome = outcome.diagnostic((*fault).note("retirement was not proved"));
        }
        return Ok(outcome);
    }
    let finished = finished?.ok_or_else(|| {
        Diagnostic::error(&code::CANCELLED, "lint was cancelled before it started")
    })?;
    let exit = worker_exit(finished)?;
    let printed = Printed {
        exit,
        stdout: stdout.read()?,
        stderr: stderr.read()?,
    };
    relay(
        ctx.json,
        reference,
        &pick.base,
        printed,
        warnings.as_slice(),
    )
    .map(Outcome::supervised)
}

fn worker_exit(finished: Finished) -> Result<u8, Failure> {
    match finished.ended {
        Ended::Exited(status) if finished.left == 0 => status
            .code()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| *n <= 3)
            .ok_or_else(|| fault(format!("the lint worker ended with {status}"))),
        Ended::Exited(_) => Err(fault(
            "the lint worker left processes that had to be stopped",
        )),
        Ended::Cancelled(_) => {
            Err(Diagnostic::error(&code::CANCELLED, "lint was cancelled").into())
        }
        Ended::NotRun(why) => Err(fault(why)),
        Ended::Retired(why) => Err(Diagnostic::error(&code::FLOOR_BROKEN, why).into()),
    }
}

fn relay(
    json: bool,
    reference: &str,
    base: &str,
    mut printed: Printed,
    warnings: &[Diagnostic],
) -> Result<Printed, Failure> {
    if !json {
        let header = format!("lint changes from {reference} ({base})\n");
        if !printed.stdout.starts_with(&header) {
            return Err(fault(
                "the lint worker supplied no report for the admitted base",
            ));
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
    if doc["command"] != "lint"
        || doc["base_ref"] != reference
        || doc["base"] != base
        || doc["exit_code"] != printed.exit
        || doc["ok"] != (printed.exit == 0)
        || !printed.stderr.is_empty()
    {
        return Err(fault(
            "the lint worker's report contradicts the admitted base or the exit",
        ));
    }
    if !warnings.is_empty() {
        let diagnostics = doc["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the lint worker's report has no diagnostics"))?;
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
    fault(format!("could not relay the lint worker's report: {error}"))
}

fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).into()
}
