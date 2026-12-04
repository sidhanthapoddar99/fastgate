use super::*;
use crate::landing::tests::{fixture, outcome, queue, request};
use crate::landing::{Job, Verdict};
use std::path::Path;

fn land(queue: &LandingQueue, branch: &str, repo: &str) -> Job {
    land_at(queue, branch, repo, now_ms())
}

fn land_at(queue: &LandingQueue, branch: &str, repo: &str, at_ms: u64) -> Job {
    let job = queue
        .submit(|_| {
            let mut request = request(branch);
            request.repository = repo.into();
            Ok(request)
        })
        .unwrap();
    let worker = queue.worker().unwrap();
    assert_eq!(worker.next().unwrap().unwrap(), job);
    let mut outcome = outcome(Verdict::Landed);
    outcome.new_main = Some(branch.to_owned());
    worker.finish_at(&job, outcome, true, at_ms).unwrap();
    job
}

fn result(checked_main: &str, verdict: PostsubmitVerdict) -> BatchResult {
    BatchResult {
        checked_main: checked_main.to_owned(),
        verdict,
        elapsed_ms: 13,
        culprit: None,
        reverted_main: None,
        reason: None,
    }
}

#[test]
fn batches_group_pending_landings_by_repository_and_publish_the_exact_green_tip() {
    let dir = fixture();
    let queue = queue(dir.path());
    let first = land(&queue, "first", "/a");
    let other = land(&queue, "extra", "/b");
    let second = land(&queue, "second", "/a");
    let worker = queue.postsubmit_worker().unwrap();
    let batch = worker.next().unwrap().unwrap();
    assert_eq!(batch.id, first.id);
    assert_eq!(batch.checked_main, "second");
    assert_eq!(
        batch.receipts.iter().map(|r| r.job.id).collect::<Vec<_>>(),
        [first.id, second.id]
    );
    assert_eq!(queue.pushable(Path::new("/a")).unwrap(), None);
    assert!(
        worker
            .finish(&batch, result("extra", PostsubmitVerdict::Passed))
            .is_err()
    );
    let third = land(&queue, "third", "/a");
    let receipts = worker
        .finish(&batch, result("second", PostsubmitVerdict::Passed))
        .unwrap();
    assert_eq!(
        queue.pushable(Path::new("/a")).unwrap().as_deref(),
        Some("second")
    );
    assert_eq!(queue.pushable(Path::new("/b")).unwrap(), None);
    assert!(
        receipts
            .iter()
            .all(|r| r.batch.as_ref().is_some_and(|b| b.id == first.id))
    );
    let other_batch = worker.next().unwrap().unwrap();
    assert_eq!(other_batch.id, other.id);
    worker
        .finish(&other_batch, result("extra", PostsubmitVerdict::Passed))
        .unwrap();
    assert_eq!(worker.next().unwrap().unwrap().id, third.id);
}

#[test]
fn red_and_interrupted_postsubmit_leave_the_last_passed_commit_pushable() {
    let dir = fixture();
    let queue = queue(dir.path());
    let repo = Path::new("/a");
    land(&queue, "green", "/a");
    let not_run = {
        let worker = queue.postsubmit_worker().unwrap();
        let green = worker.next().unwrap().unwrap();
        worker
            .finish(&green, result("green", PostsubmitVerdict::Passed))
            .unwrap();
        record_red_batch(&queue, &worker);
        let not_run = land(&queue, "interrupted", "/a");
        assert_eq!(worker.next().unwrap().unwrap().id, not_run.id);
        not_run
    };
    let worker = queue.postsubmit_worker().unwrap();
    assert!(worker.next().unwrap().is_none());
    assert_eq!(queue.pushable(repo).unwrap().as_deref(), Some("green"));
    let State::Finished(receipt) = queue.lookup(not_run.id).unwrap() else {
        panic!("the interrupted batch is resolved at startup");
    };
    assert!(matches!(
        receipt.postsubmit,
        PostsubmitState::Finished(Postsubmit {
            verdict: PostsubmitVerdict::CouldNotRun,
            ..
        })
    ));
}

fn record_red_batch(queue: &LandingQueue, worker: &PostsubmitWorker<'_>) {
    let culprit = land(queue, "culprit", "/a");
    let later = land(queue, "later", "/a");
    let red = worker.next().unwrap().unwrap();
    let mut attributed = result("later", PostsubmitVerdict::Red);
    attributed.culprit = Some(culprit.id);
    attributed.reverted_main = Some("revert".to_owned());
    let receipts = worker.finish(&red, attributed).unwrap();
    assert_eq!(receipts[1].job.id, later.id);
    assert_eq!(
        receipts[1].batch.as_ref().unwrap().culprit,
        Some(culprit.id)
    );
}

#[test]
fn postsubmit_window_is_machine_wide_and_extends_past_a_slow_attempt() {
    let dir = fixture();
    let queue = queue(dir.path());
    let first = land(&queue, "first", "/a");
    let second = land(&queue, "second", "/b");
    let window = Duration::from_millis(20);
    {
        let worker = queue.postsubmit_worker().unwrap();
        let batch = ready(&worker, window, 10);
        assert_eq!(batch.id, first.id);
        let unavailable = result("first", PostsubmitVerdict::CouldNotRun);
        worker.finish_at(&batch, unavailable, 80).unwrap();
    }
    let worker = queue.postsubmit_worker().unwrap();
    assert_eq!(
        worker.next_after(window, 79).unwrap(),
        PostsubmitNext::Wait(window)
    );
    assert_eq!(
        worker.next_after(window, 99).unwrap(),
        PostsubmitNext::Wait(Duration::from_millis(1))
    );
    assert_eq!(ready(&worker, window, 100).id, second.id);
}

#[test]
fn a_preempted_group_has_a_visible_verdict_and_retries_the_same_head_with_a_fresh_log() {
    let dir = fixture();
    let queue = queue(dir.path());
    let first = land(&queue, "first", "/a");
    let second = land(&queue, "second", "/a");
    let window = Duration::from_millis(20);
    let (interrupted, later) = {
        let worker = queue.postsubmit_worker().unwrap();
        let batch = ready(&worker, window, 10);
        let later = land(&queue, "later", "/a");
        worker
            .preempted_at(&batch, 11, "foreground arrived".to_owned(), 21)
            .unwrap();
        (batch, later)
    };
    assert_retry_visible(&queue, first.id);
    let worker = queue.postsubmit_worker().unwrap();
    assert_eq!(
        worker.next_after(window, 40).unwrap(),
        PostsubmitNext::Wait(Duration::from_millis(1))
    );
    let retried = ready(&worker, window, 41);
    assert_eq!(retried.id, interrupted.id);
    assert_eq!(retried.attempt, 2);
    assert_eq!(retried.checked_main, "second");
    assert_ne!(retried.log, interrupted.log);
    assert_eq!(ids(&retried), [first.id, second.id]);
    let passed = result("second", PostsubmitVerdict::Passed);
    assert!(worker.finish_at(&interrupted, passed.clone(), 50).is_err());
    worker.finish_at(&retried, passed, 50).unwrap();
    assert_eq!(
        queue.pushable(Path::new("/a")).unwrap().as_deref(),
        Some("second")
    );
    assert_eq!(ids(&ready(&worker, window, 70)), [later.id]);
}

fn ids(batch: &PostsubmitBatch) -> Vec<Id> {
    batch
        .receipts
        .iter()
        .map(|receipt| receipt.job.id)
        .collect()
}

#[test]
fn capacity_deferral_keeps_the_exact_group_and_spends_no_start_window() {
    let dir = fixture();
    let queue = queue(dir.path());
    let first = land(&queue, "first", "/a");
    let second = land(&queue, "second", "/a");
    let window = Duration::from_millis(20);
    let worker = queue.postsubmit_worker().unwrap();
    let batch = ready(&worker, window, 10);
    let later = land(&queue, "later", "/a");
    let deferred = worker
        .defer_at(
            &batch,
            1,
            "memory is busy".to_owned(),
            Duration::from_millis(4),
            false,
            11,
        )
        .unwrap();
    assert_eq!(queue.pushable(Path::new("/a")).unwrap(), None);
    assert!(matches!(deferred[0].postsubmit, PostsubmitState::Retry(_)));
    let report = deferred[0].batch.as_ref().unwrap();
    assert_eq!(report.reason.as_deref(), Some("memory is busy"));
    assert_eq!(report.deferral.as_ref().unwrap().since_ms, 11);
    assert_eq!(report.deferral.as_ref().unwrap().next_probe_ms, 15);
    assert_eq!(
        worker.next_after(window, 14).unwrap(),
        PostsubmitNext::Wait(Duration::from_millis(1))
    );
    let retry = ready(&worker, window, 15);
    assert_eq!(retry.id, batch.id);
    assert_eq!(retry.checked_main, batch.checked_main);
    assert_eq!(ids(&retry), [first.id, second.id]);
    worker
        .finish_at(&retry, result("second", PostsubmitVerdict::Passed), 20)
        .unwrap();
    assert_eq!(
        queue.pushable(Path::new("/a")).unwrap().as_deref(),
        Some("second")
    );
    assert_eq!(ids(&ready(&worker, window, 40)), [later.id]);
}

fn ready(worker: &PostsubmitWorker<'_>, window: Duration, now_ms: u64) -> PostsubmitBatch {
    let PostsubmitNext::Ready(batch) = worker.next_after(window, now_ms).unwrap() else {
        panic!("postsubmit attempt should be eligible");
    };
    batch
}

#[test]
fn two_preemptions_protect_only_the_original_batch_after_its_window() {
    let dir = fixture();
    let queue = queue(dir.path());
    let first = land_at(&queue, "first", "/a", 100);
    let second = land_at(&queue, "second", "/a", 101);
    let window = Duration::from_millis(20);
    {
        let worker = queue.postsubmit_worker().unwrap();
        let batch = ready(&worker, window, 102);
        assert!(!batch.is_protected());
        preempt(&worker, &batch, 110);
    }
    land_at(&queue, "later", "/a", 120);
    let worker = queue.postsubmit_worker().unwrap();
    let second_attempt = ready(&worker, window, 130);
    assert!(!second_attempt.is_protected());
    defer(&worker, &second_attempt, 131, false);
    let restarted = ready(&worker, window, 135);
    assert!(!restarted.is_protected());
    preempt(&worker, &restarted, 140);
    assert_eq!(
        worker.next_after(window, 159).unwrap(),
        PostsubmitNext::Wait(Duration::from_millis(1))
    );
    let protected = ready(&worker, window, 160);
    assert!(protected.is_protected());
    assert_eq!(protected.attempt, 3);
    assert_eq!(ids(&protected), [first.id, second.id]);
    assert_eq!(protected.checked_main, "second");
}

#[test]
fn an_hour_since_the_oldest_landing_protects_one_started_attempt() {
    let dir = fixture();
    let queue = queue(dir.path());
    let first = land_at(&queue, "oldest", "/a", 100);
    let hour = 3_600_000;
    let second = land_at(&queue, "newest", "/a", hour);
    let window = Duration::from_millis(20);
    let worker = queue.postsubmit_worker().unwrap();
    let first_probe = ready(&worker, window, hour + 96);
    assert!(!first_probe.is_protected());
    defer(&worker, &first_probe, hour + 96, false);
    let protected_probe = ready(&worker, window, hour + 100);
    assert!(protected_probe.is_protected());
    assert_eq!(ids(&protected_probe), [first.id, second.id]);
    defer(&worker, &protected_probe, hour + 101, false);
    let protected = ready(&worker, window, hour + 105);
    assert!(protected.is_protected());
    defer(&worker, &protected, hour + 110, true);
    let later = ready(&worker, window, hour + 130);
    assert_eq!(later.checked_main, protected.checked_main);
    assert!(!later.is_protected());
}

#[test]
fn a_legacy_landing_ages_from_its_first_claim_after_upgrade() {
    let dir = fixture();
    let queue = queue(dir.path());
    let job = land_at(&queue, "legacy", "/a", 100);
    let mut ledger = queue.read().unwrap();
    let State::Finished(receipt) = &mut ledger.states[0] else {
        panic!("the legacy landing has a receipt");
    };
    receipt.landed_at_ms = None;
    queue.save(&ledger).unwrap();

    let first_claim_ms = 9_000_000;
    {
        let worker = queue.postsubmit_worker().unwrap();
        let batch = ready(&worker, Duration::ZERO, first_claim_ms);
        assert!(!batch.is_protected());
        defer(&worker, &batch, first_claim_ms, false);
    }
    let worker = queue.postsubmit_worker().unwrap();
    let batch = ready(&worker, Duration::ZERO, first_claim_ms + 3_600_000);
    assert_eq!(batch.id, job.id);
    assert!(batch.is_protected());
}

fn preempt(worker: &PostsubmitWorker<'_>, batch: &PostsubmitBatch, at_ms: u64) {
    worker
        .preempted_at(batch, 1, "foreground arrived".to_owned(), at_ms)
        .unwrap();
}

fn defer(worker: &PostsubmitWorker<'_>, batch: &PostsubmitBatch, at_ms: u64, spent_window: bool) {
    worker
        .defer_at(
            batch,
            1,
            "the current grant is busy".to_owned(),
            Duration::from_millis(4),
            spent_window,
            at_ms,
        )
        .unwrap();
}

fn assert_retry_visible(queue: &LandingQueue, id: Id) {
    assert!(queue.has_postsubmit().unwrap());
    assert_eq!(queue.pushable(Path::new("/a")).unwrap(), None);
    let State::Finished(receipt) = queue.lookup(id).unwrap() else {
        panic!("the interrupted attempt has a receipt");
    };
    assert!(!receipt.postsubmit.outstanding());
    assert_eq!(
        receipt.postsubmit.result().unwrap().verdict,
        PostsubmitVerdict::CouldNotRun
    );
}
