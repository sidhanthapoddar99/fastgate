//! Group landings by repository and check the newest exact commit in a separate queue job.

mod attribution;
mod checks;
pub(super) use checks::{CONFIGURED_WORKER, dispatch_configured};
mod snapshot;

use super::{capture, fault, io_fault, preflight, worker};
use capture::Log;
use fastgate_diag::Result;
use fastgate_home::Home;
use fastgate_queue::landing::{
    BatchResult, LandingQueue, PostsubmitBatch, PostsubmitNext, PostsubmitVerdict, Receipt,
};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) fn drain() -> Result<()> {
    let home = Home::open(&fastgate_home::locate()?)?;
    let queue = LandingQueue::open(&home)?;
    let worker = queue.postsubmit_worker()?;
    let window = window()?;
    loop {
        match worker.next_after(window, fastgate_queue::model::now_ms())? {
            PostsubmitNext::Wait(delay) => std::thread::sleep(delay.min(Duration::from_secs(30))),
            PostsubmitNext::Empty => return Ok(()),
            PostsubmitNext::Ready(batch) => {
                let (result, preempted) = run(&queue, &batch);
                if preempted {
                    worker.preempted(
                        &batch,
                        result.elapsed_ms,
                        result.reason.unwrap_or_default(),
                    )?;
                } else {
                    worker.finish(&batch, result)?;
                }
            }
        }
    }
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

fn run(queue: &LandingQueue, batch: &PostsubmitBatch) -> (BatchResult, bool) {
    let start = Instant::now();
    let mut result = BatchResult {
        checked_main: batch.checked_main.clone(),
        verdict: PostsubmitVerdict::CouldNotRun,
        elapsed_ms: 0,
        culprit: None,
        reverted_main: None,
        reason: None,
    };
    let mut preempted = false;
    if let Err(why) = Log::create(&batch.log)
        .map_err(io_fault)
        .and_then(|mut log| {
            let checked = check_batch(queue, batch, &mut result, &mut log);
            if let Err(why) = &checked {
                let _ = log.line(&why.to_string());
            }
            checked
        })
    {
        preempted = why.code.id == fastgate_diag::codes::queue::CANCELLED.id;
        result.reason = Some(why.cause);
    }
    result.elapsed_ms = capture::millis(start);
    (result, preempted)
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
    let checked = check_at(&workspace, tip, &batch.checked_main, None, log)?;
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
    only: Option<&BTreeSet<checks::FailureId>>,
    log: &mut Log,
) -> Result<checks::CheckResult> {
    if let Some(checked) = snapshot::warm(receipt, head, |path| {
        checks::run(path, &receipt.job.home, workspace.path(), only, log)
    })? {
        return Ok(checked);
    }
    let checkout = workspace.checkout(head, log)?;
    let checked = checks::run(
        checkout.path(),
        &receipt.job.home,
        workspace.path(),
        only,
        log,
    )?;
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

fn home_for(receipt: &Receipt) -> &Path {
    &receipt.job.home
}
