use super::{Log, checks, fault, io_fault, landed, preflight, snapshot, worker};
use fastgate_diag::{Diagnostic, Result, codes::run::NO_REPORT};
use fastgate_queue::landing::{
    BatchResult, LandingQueue, PostsubmitBatch, PostsubmitVerdict, Receipt,
};
use std::collections::BTreeSet;

type Cases = BTreeSet<checks::FailureId>;

pub(super) fn repair(
    queue: &LandingQueue,
    batch: &PostsubmitBatch,
    workspace: &snapshot::Workspace<'_>,
    failures: &Cases,
    result: &mut BatchResult,
    log: &mut Log,
) -> Result<()> {
    if failures.is_empty() {
        return Err(fault(
            "the red postsubmit did not identify failing cases for replay",
        ));
    }
    let checkout = workspace.checkout(&batch.checked_main, log)?;
    let (culprit, base) = locate(batch, workspace, &checkout, failures, log)?;
    result.culprit = Some(culprit.job.id);
    let draft = worker::draft(&culprit.job);
    let current = preflight::validate_main(&draft, None)?;
    worker::git::require_ancestor(&batch.repository, &batch.checked_main, &current)?;
    let repaired = build_revert(&checkout, culprit, &base, &current, log)?;
    let checked = checks::run(
        checkout.path(),
        checks::Execution::new(culprit, workspace.path(), batch.is_protected()),
        Some(failures),
        log,
    )?;
    if !replay(checked, failures)?.is_empty() {
        return Err(fault(
            "the proposed revert still fails the attributed cases",
        ));
    }
    checkout.verify(&repaired)?;
    let _landing = queue.worker_with_recovery(worker::git::promoted)?;
    finish_revert(&draft, checkout.path(), &current, &repaired, log)?;
    result.reverted_main = Some(repaired);
    Ok(())
}

fn locate<'a>(
    batch: &'a PostsubmitBatch,
    workspace: &snapshot::Workspace<'_>,
    checkout: &snapshot::Checkout,
    failures: &Cases,
    log: &mut Log,
) -> Result<(&'a Receipt, String)> {
    let first = batch
        .receipts
        .first()
        .ok_or_else(|| fault("the postsubmit group is empty"))?;
    let baseline = worker::git::promotion_base(&first.job, landed(first)?)?;
    let tip = batch.receipts.last().expect("the group is nonempty");
    let execution = checks::Execution::new(tip, workspace.path(), batch.is_protected());
    let mut rerun = |head: &str| {
        checkout.switch(head, log)?;
        let checked = checks::run(checkout.path(), execution, Some(failures), log)?;
        checkout.verify(head)?;
        replay(checked, failures)
    };
    let before = rerun(&baseline)?;
    if !before.is_empty() {
        return Err(fault("the same cases already failed before this group"));
    }
    let mut culprit = None;
    let mut expected_base = baseline;
    for receipt in &batch.receipts {
        let head = landed(receipt)?;
        let base = worker::git::promotion_base(&receipt.job, head)?;
        if base != expected_base {
            return Err(fault(
                "the grouped landings no longer form a contiguous history",
            ));
        }
        let failed = rerun(head)?;
        check_transition(failures, &failed, culprit.is_some())?;
        if culprit.is_none() && !failed.is_empty() {
            culprit = Some((receipt, base));
        }
        expected_base = head.to_owned();
    }
    culprit.ok_or_else(|| fault("the failed cases did not reproduce on a landed commit"))
}

fn check_transition(expected: &Cases, failed: &Cases, found: bool) -> Result<()> {
    if failed == expected || (!found && failed.is_empty()) {
        return Ok(());
    }
    Err(fault(
        "the failed cases did not identify one reproducible culprit",
    ))
}

fn replay(result: checks::CheckResult, cases: &Cases) -> Result<Cases> {
    let seen: Cases = result
        .failures
        .iter()
        .chain(&result.passed)
        .chain(&result.absent)
        .cloned()
        .collect();
    let count = result.failures.len() + result.passed.len() + result.absent.len();
    let unresolved = result.verdict == PostsubmitVerdict::CouldNotRun && result.absent.is_empty();
    if unresolved || &seen != cases || count != cases.len() {
        return Err(Diagnostic::error(
            &NO_REPORT,
            "could not account for every failing case in the replay",
        )
        .into());
    }
    Ok(result.failures)
}

fn build_revert(
    checkout: &snapshot::Checkout,
    culprit: &Receipt,
    base: &str,
    current: &str,
    log: &mut Log,
) -> Result<String> {
    checkout.switch(current, log)?;
    let head = landed(culprit)?;
    worker::git::require_ancestor(checkout.path(), base, head)?;
    let tree = worker::git::tree(checkout.path(), head)?;
    let delta = worker::git::read(
        checkout.path(),
        &[
            "-c",
            "user.name=Fastgate Landing Queue",
            "-c",
            "user.email=fastgate@localhost",
            "commit-tree",
            &tree,
            "-p",
            base,
            "-m",
            "Fastgate landing delta",
        ],
    )?;
    checkout.run(&["revert", "--no-commit", &delta], log)?;
    let message = format!("Revert landing {} ({head})", culprit.job.id);
    checkout.run(&["commit", "--quiet", "-m", &message], log)?;
    let repaired = worker::git::read(checkout.path(), &["rev-parse", "--verify", "HEAD"])?;
    checkout.verify(&repaired)?;
    Ok(repaired)
}

fn finish_revert(
    draft: &preflight::Draft,
    snapshot: &std::path::Path,
    current: &str,
    repaired: &str,
    log: &mut Log,
) -> Result<()> {
    let _lock = worker::git::lock(&draft.repo)?;
    preflight::validate_main(draft, Some(current))?;
    let mut fetch = worker::git::command(&draft.repo);
    fetch.args([
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-write-fetch-head",
        "--",
    ]);
    fetch.arg(snapshot).arg(repaired);
    if !log.run(&mut fetch).map_err(io_fault)?.success() {
        return Err(fault("could not import the checked revert"));
    }
    preflight::validate_main(draft, Some(current))?;
    worker::promotion::advance(
        &draft.repo,
        &draft.default,
        current,
        repaired,
        "fastgate-postsubmit-revert",
        log,
    )?;
    preflight::validate_main(draft, Some(repaired))?;
    Ok(())
}
