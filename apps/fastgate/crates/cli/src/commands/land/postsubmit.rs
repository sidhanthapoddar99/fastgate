//! Group landings by repository and check the newest exact commit in a separate queue job.

mod attribution;
mod checks;
pub(super) use checks::{CONFIGURED_WORKER, dispatch_configured};
mod snapshot;

use super::{
    capture, fault, io_fault,
    launch::{self, ScopeIssue},
    preflight, worker,
};
use capture::Log;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_home::Home;
use fastgate_queue::landing::{
    BatchResult, LandingQueue, PostsubmitBatch, PostsubmitNext, PostsubmitVerdict,
    PostsubmitWorker, Receipt,
};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const CAPACITY_POLL: Duration = Duration::from_secs(1);

enum End {
    Finished,
    Refused,
    Preempted,
    Deferred { spent_window: bool },
}

pub(super) fn drain() -> Result<()> {
    let home = Home::open(&fastgate_home::locate()?)?;
    let queue = LandingQueue::open(&home)?;
    let worker = queue.postsubmit_worker()?;
    let mut issue = launch::scope_issue();
    let window = if issue.is_some() {
        Duration::ZERO
    } else {
        window()?
    };
    loop {
        match worker.next_after(window, fastgate_queue::model::now_ms())? {
            PostsubmitNext::Wait(delay) => {
                std::thread::sleep(delay.min(Duration::from_secs(30)));
                if matches!(issue, Some(ScopeIssue::Retry(_))) {
                    match launch::retry_scope(home.root()) {
                        Ok(()) => return Ok(()),
                        Err(why) => issue = Some(why),
                    }
                }
            }
            PostsubmitNext::Empty => return Ok(()),
            PostsubmitNext::Ready(batch) => {
                let (result, end) = run(&queue, &batch, issue.as_ref());
                settle(&worker, &batch, result, end, window)?;
            }
        }
    }
}

fn settle(
    worker: &PostsubmitWorker<'_>,
    batch: &PostsubmitBatch,
    result: BatchResult,
    end: End,
    window: Duration,
) -> Result<()> {
    match end {
        End::Preempted => {
            worker.preempted(batch, result.elapsed_ms, result.reason.unwrap_or_default())?;
        }
        End::Deferred { spent_window } => {
            let recheck = if spent_window {
                CAPACITY_POLL.max(window)
            } else {
                CAPACITY_POLL
            };
            worker.defer(
                batch,
                result.elapsed_ms,
                result.reason.unwrap_or_default(),
                recheck,
                spent_window,
            )?;
        }
        End::Refused => {
            worker.refuse(batch, result.elapsed_ms, result.reason.unwrap_or_default())?;
        }
        End::Finished => {
            worker.finish(batch, result)?;
        }
    }
    Ok(())
}

pub(super) fn window() -> Result<Duration> {
    let Some(value) = std::env::var_os(super::WINDOW) else {
        return Ok(Duration::from_secs(20 * 60));
    };
    let value = value
        .to_str()
        .ok_or_else(|| fault(format!("{} must be text", super::WINDOW)))?;
    fastgate_config::build::duration::parse(value)
        .map_err(|why| fault(format!("{}: {why}", super::WINDOW)))
}

fn run(
    queue: &LandingQueue,
    batch: &PostsubmitBatch,
    issue: Option<&ScopeIssue>,
) -> (BatchResult, End) {
    let start = Instant::now();
    let mut result = BatchResult {
        checked_main: batch.checked_main.clone(),
        verdict: PostsubmitVerdict::CouldNotRun,
        elapsed_ms: 0,
        culprit: None,
        reverted_main: None,
        reason: None,
    };
    let mut end = End::Finished;
    let log = if batch.repeats_probe() {
        Log::replace_probe(&batch.log)
    } else {
        Log::create(&batch.log)
    };
    if let Err(why) = log.map_err(io_fault).and_then(|mut log| {
        let checked = match issue {
            Some(ScopeIssue::Unavailable(reason)) => {
                Err(Diagnostic::error(&code::SPECULATION_UNAVAILABLE, reason.clone()).into())
            }
            Some(ScopeIssue::Retry(reason)) => {
                end = End::Deferred {
                    spent_window: false,
                };
                Err(Diagnostic::error(&code::COMMAND_NOT_RUN, reason.clone()).into())
            }
            None => check_batch(queue, batch, &mut result, &mut log),
        };
        if let Err(why) = &checked {
            let _ = log.line(&why.to_string());
        }
        checked
    }) {
        if matches!(end, End::Finished) {
            end = classify(&why, result.verdict, batch.is_protected());
        }
        if !matches!(end, End::Finished)
            || [
                fastgate_diag::codes::run::POSTSUBMIT_TOOLS.id,
                fastgate_diag::codes::run::NO_REPORT.id,
            ]
            .contains(&why.code.id)
        {
            result.verdict = PostsubmitVerdict::CouldNotRun;
            result.culprit = None;
            result.reverted_main = None;
        }
        result.reason = Some(why.cause);
    }
    result.elapsed_ms = capture::millis(start);
    (result, end)
}

fn classify(why: &Diagnostic, verdict: PostsubmitVerdict, protected: bool) -> End {
    match why.code.id {
        id if id == code::FOREGROUND_PREEMPTED.id && !protected => End::Preempted,
        id if [
            code::WOULD_WAIT.id,
            code::ADMISSION_EXPIRED.id,
            code::QUEUE_CUTOVER_BUSY.id,
        ]
        .contains(&id) =>
        {
            // A red replay can itself be delayed after the main test payload has run.
            End::Deferred {
                spent_window: verdict == PostsubmitVerdict::Red,
            }
        }
        id if verdict == PostsubmitVerdict::CouldNotRun
            && [
                code::SPECULATION_UNAVAILABLE.id,
                code::NEVER_FITS.id,
                code::NO_BUDGET.id,
            ]
            .contains(&id) =>
        {
            End::Refused
        }
        _ => End::Finished,
    }
}

fn check_batch(
    queue: &LandingQueue,
    batch: &PostsubmitBatch,
    result: &mut BatchResult,
    log: &mut Log,
) -> Result<()> {
    let tip = batch
        .receipts
        .last()
        .ok_or_else(|| fault("the postsubmit group is empty"))?;
    let draft = worker::draft(&tip.job);
    let main = preflight::validate_main(&draft, None)?;
    worker::git::require_ancestor(&batch.repository, &batch.checked_main, &main)?;
    for receipt in &batch.receipts {
        worker::git::require_ancestor(&batch.repository, landed(receipt)?, &batch.checked_main)?;
    }
    let workspace = snapshot::Workspace::new(batch)?;
    let checked = check_at(
        &workspace,
        tip,
        &batch.checked_main,
        batch.is_protected(),
        None,
        log,
    )?;
    if checked.verdict == PostsubmitVerdict::Passed {
        let _fence = queue.worker_with_recovery(worker::git::promoted)?;
        let current = preflight::validate_main(&draft, None)?;
        worker::git::require_ancestor(&batch.repository, &batch.checked_main, &current)?;
        result.verdict = PostsubmitVerdict::Passed;
    } else if checked.verdict == PostsubmitVerdict::Red {
        result.verdict = PostsubmitVerdict::Red;
        if !checked.aggregate_failures.is_empty() {
            return Err(fault(format!(
                "postsubmit failed without exact case IDs for {}; auto-revert requires a proved culprit",
                checked.aggregate_failures.join(", ")
            )));
        }
        attribution::repair(queue, batch, &workspace, &checked.failures, result, log)?;
    } else if !checked.failures.is_empty() || !checked.aggregate_failures.is_empty() {
        result.reason =
            Some("some cases failed before postsubmit could finish all checks".to_owned());
    }
    Ok(())
}

fn check_at(
    workspace: &snapshot::Workspace<'_>,
    receipt: &Receipt,
    head: &str,
    protected: bool,
    only: Option<&BTreeSet<checks::FailureId>>,
    log: &mut Log,
) -> Result<checks::CheckResult> {
    let execution = checks::Execution::new(receipt, workspace.path(), protected);
    if let Some(checked) = snapshot::warm(receipt, head, |path| {
        checks::run(path, execution, only, log)
    })? {
        return Ok(checked);
    }
    let checkout = workspace.checkout(head, log)?;
    let checked = checks::run(checkout.path(), execution, only, log)?;
    checkout.verify(head)?;
    Ok(checked)
}

fn landed(receipt: &Receipt) -> Result<&str> {
    receipt
        .outcome
        .new_main
        .as_deref()
        .ok_or_else(|| fault("a postsubmit landing has no commit"))
}
