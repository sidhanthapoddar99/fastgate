//! Dispatch a leaf on its own admitted job and keep the existing run report.

use super::{Ctx, Ended, Failure, Home, Launch, Outcome, Queue, Request, RunId, Work};
use super::{fault, finish, output_fault, queue_fault, sample_peaks};
use crate::frame::{TargetJob, WorkerPlan};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::jobs::invocation::Close;
use fast_gate_queue::jobs::lifecycle::Verdict;
use fast_gate_queue::launch::Interrupt;
use std::fs::File;
use std::time::Instant;

pub(super) fn independent_leaf<'a>(ctx: &Ctx<'_>, work: &'a Work<'_>) -> Option<&'a str> {
    let [target] = work.picked.targets.as_slice() else {
        return None;
    };
    if ctx.path.as_slice() != ["run"] {
        return None;
    }
    let config = &work.loaded.config;
    config
        .execution_names(target)
        .into_iter()
        .all(|name| {
            config
                .runs
                .get(name)
                .is_some_and(|run| run.needs.is_empty())
                && !config
                    .external
                    .iter()
                    .any(|external| external.targets.contains(name))
        })
        .then_some(target.as_str())
}

pub(super) fn single(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    warnings: Vec<Diagnostic>,
    work: &Work<'_>,
    request: Request,
    target: &str,
) -> Result<Outcome, Failure> {
    let timeout = work.loaded.config.runs[target].timeout;
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| fault("the target deadline cannot be represented"))?;
    let ledger = queue.store.activate_jobs()?;
    let mut queue = queue.clone();
    queue.store = ledger.store()?;
    let invocation = ledger.register_invocation(RunId::new(work.run_id)?, &request.worktree)?;
    let result = supervise(
        ctx,
        home,
        &queue,
        &ledger,
        &invocation,
        warnings,
        (work, request, target, deadline),
    );
    match result {
        Ok(outcome) => {
            ledger.drain_invocation(&invocation)?;
            Ok(outcome)
        }
        Err(failure) => {
            let _ = ledger.close_invocation(
                &invocation,
                Close::Stop("the leaf coordinator could not finish".into()),
            );
            let _ = ledger.drain_invocation(&invocation);
            Err(failure)
        }
    }
}

fn supervise(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    ledger: &fast_gate_queue::store::JobLedger,
    invocation: &fast_gate_queue::model::Registration,
    mut warnings: Vec<Diagnostic>,
    (work, request, target, deadline): (&Work<'_>, Request, &str, Instant),
) -> Result<Outcome, Failure> {
    let mut plan = TargetJob {
        selection: work.picked.targets.clone(),
        target: target.into(),
        registration: invocation.clone(),
    };
    let input = plan.input().map_err(output_fault)?;
    let id = request.run.clone();
    let (project, timing, class) = (
        request.project.clone(),
        request.target.clone(),
        request.class,
    );
    let report = rustix::fs::memfd_create(c"fast-gate-job-report", rustix::fs::MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(output_fault)?;
    let writer = report.try_clone().map_err(output_fault)?;
    let interrupt = Interrupt::catch().map_err(output_fault)?;
    ledger.register_job(id.clone(), invocation.clone(), input.clone(), deadline)?;
    let ready = ledger.ready_job(&id, invocation)?;
    let mut job = queue
        .admit_job(request, &ready, &mut |_| {})
        .map_err(queue_fault)?;
    plan.registration = job.grant().registration;
    let args = crate::frame::worker_args(&WorkerPlan::Target(plan)).map_err(output_fault)?;
    let start = job.launch(&input, &args, |cmd| {
        cmd.stdout(writer);
        if ctx.json {
            cmd.stderr(std::process::Stdio::null());
        }
    })?;
    let Launch::Started(started) = start else {
        job.finish_unstarted("the job was cancelled before launch".into())?;
        return Err(
            Diagnostic::error(&code::CANCELLED, "the job was cancelled before launch").into(),
        );
    };
    let mut peaks = [None];
    let retired = job.retire_observed(*started, &interrupt, |slice| {
        sample_peaks(slice, work, &mut peaks)
    })?;
    let receipt = retired.finished();
    if matches!(receipt.ended, Ended::Exited(_))
        && let Some(measured) = receipt.measured
        && let Err(d) = queue.store.record_run(&project, &timing, class, measured)
    {
        warnings.push(Diagnostic {
            severity: fast_gate_diag::Severity::Warning,
            ..*d
        });
    }
    if matches!(receipt.ended, Ended::Retired(_)) {
        fast_gate_run::folder::Scratch::sweep_only(home.root(), &mut warnings);
    }
    let outcome = finish(
        ctx,
        report,
        (receipt, interrupt.requested()),
        warnings,
        work.picked.targets.iter().zip(peaks),
    );
    let verdict = match (&receipt.ended, &outcome) {
        (Ended::Exited(exit), Ok(_)) if !interrupt.requested() && exit.success() => Verdict::Pass,
        (Ended::Exited(exit), Ok(_)) if exit.code() == Some(1) => Verdict::Fail,
        _ => Verdict::Unjudged("no matching judged worker report".into()),
    };
    retired.finish(verdict)?;
    outcome
}
