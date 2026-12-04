use super::*;
use std::collections::BTreeMap;
use std::path::Path;

pub(super) fn fixture() -> tempfile::TempDir {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&checkout).unwrap();
    tempfile::tempdir_in(checkout).unwrap()
}

pub(super) fn queue(dir: &Path) -> LandingQueue {
    LandingQueue::at(dir.join("live"), dir.join(DIRECTORY), dir.to_path_buf()).unwrap()
}

pub(super) fn request(branch: &str) -> Request {
    Request {
        repository: "/fixture/main".into(),
        worktree: PathBuf::from("/fixture").join(branch),
        default_branch: "main".into(),
        branch: branch.to_owned(),
        base: "base".into(),
        head: "head".into(),
        version_args: Vec::new(),
        prepare: false,
    }
}

pub(super) fn outcome(verdict: Verdict) -> Outcome {
    Outcome {
        verdict,
        previous_main: None,
        new_main: (verdict == Verdict::Landed).then(|| "commit".to_owned()),
        gate_ms: 13,
        rung_ms: BTreeMap::from([("test".to_owned(), 10)]),
        reason: None,
    }
}

#[test]
fn submit_sees_running_and_queued_jobs_and_can_refuse_without_writing() {
    let dir = fixture();
    let queue = queue(dir.path());
    let first = queue
        .submit(|ahead| {
            assert!(ahead.is_empty());
            Ok(request("first"))
        })
        .unwrap();
    let worker = queue.worker().unwrap();
    assert_eq!(worker.next().unwrap().unwrap(), first);
    let second = queue
        .submit(|ahead| {
            assert_eq!(ahead, std::slice::from_ref(&first));
            Ok(request("second"))
        })
        .unwrap();
    let refused = queue.submit(|ahead| {
        assert_eq!(ahead, &[first.clone(), second.clone()]);
        Err(queue.error("conflicting branch"))
    });
    assert!(refused.is_err());
    worker.finish(&first, outcome(Verdict::Red), false).unwrap();
    assert_eq!(worker.next().unwrap().unwrap(), second);
    worker
        .finish(&second, outcome(Verdict::Landed), false)
        .unwrap();
    assert!(worker.next().unwrap().is_none());
}

#[test]
fn an_interrupted_claim_is_finished_without_running_it_again() {
    let dir = fixture();
    let queue = queue(dir.path());
    let first = queue.submit(|_| Ok(request("first"))).unwrap();
    let second = queue.submit(|_| Ok(request("second"))).unwrap();
    {
        let worker = queue.worker().unwrap();
        assert_eq!(worker.next().unwrap().unwrap(), first);
        assert!(worker.next().is_err());
        assert!(
            worker
                .finish(&second, outcome(Verdict::Landed), false)
                .is_err()
        );
    }
    let worker = queue.worker().unwrap();
    let State::Finished(receipt) = queue.lookup(first.id).unwrap() else {
        panic!("the interrupted landing needs a terminal receipt");
    };
    assert_eq!(receipt.outcome.verdict, Verdict::CouldNotRun);
    assert_eq!(receipt.outcome.new_main, None);
    assert_eq!(worker.next().unwrap().unwrap(), second);
}

#[test]
fn landing_is_visible_while_postsubmit_is_pending_and_a_red_job_preserves_it() {
    let dir = fixture();
    let queue = queue(dir.path());
    let job = queue.submit(|_| Ok(request("branch"))).unwrap();
    let worker = queue.worker().unwrap();
    assert_eq!(worker.next().unwrap().unwrap(), job);
    let receipt = worker.finish(&job, outcome(Verdict::Landed), true).unwrap();
    assert_eq!(receipt.postsubmit, PostsubmitState::Pending);
    let postsubmit = Postsubmit {
        name: "parity".to_owned(),
        verdict: PostsubmitVerdict::Red,
        elapsed_ms: 19,
        log: job.postsubmit_log.clone(),
    };
    let receipt = queue.record_postsubmit(job.id, postsubmit.clone()).unwrap();
    assert_eq!(
        receipt.postsubmit,
        PostsubmitState::Finished(postsubmit.clone())
    );
    assert_eq!(receipt.outcome.verdict, Verdict::Landed);
    assert!(queue.record_postsubmit(job.id, postsubmit).is_err());
    let saved: Receipt =
        serde_json::from_slice(&std::fs::read(job.receipt_path()).unwrap()).unwrap();
    assert_eq!(saved, receipt);
}

#[test]
fn different_homes_share_the_fifo_and_each_receives_its_own_output_paths() {
    let dir = fixture();
    let a = queue(dir.path());
    let b = LandingQueue::at(
        dir.path().join("live"),
        dir.path().join("other-logs"),
        dir.path().join("other-home"),
    )
    .unwrap();
    let first = a.submit(|_| Ok(request("first"))).unwrap();
    let second = b
        .submit(|ahead| {
            assert_eq!(ahead, std::slice::from_ref(&first));
            Ok(request("second"))
        })
        .unwrap();
    assert!(first.log.starts_with(&a.logs));
    assert!(second.log.starts_with(&b.logs));
    assert_eq!(first.home, a.home);
    assert_eq!(second.home, b.home);
    let worker = b.worker().unwrap();
    assert_eq!(worker.next().unwrap().unwrap(), first);
    worker
        .finish(&first, outcome(Verdict::Landed), false)
        .unwrap();
    assert!(first.receipt_path().exists());
    assert_eq!(worker.next().unwrap().unwrap(), second);
}

#[test]
fn only_completed_receipts_expire_when_history_fills() {
    let dir = fixture();
    let queue = queue(dir.path());
    let worker = queue.worker().unwrap();
    let interrupted = queue.submit(|_| Ok(request("retry"))).unwrap();
    worker.next().unwrap().unwrap();
    worker
        .finish(&interrupted, outcome(Verdict::Landed), true)
        .unwrap();
    {
        let postsubmit = queue.postsubmit_worker().unwrap();
        let batch = postsubmit.next().unwrap().unwrap();
        postsubmit
            .preempted(&batch, 1, "scheduler interrupted".to_owned())
            .unwrap();
    }
    assert!(queue.has_postsubmit().unwrap());
    let waiting = queue.submit(|_| Ok(request("first"))).unwrap();
    worker.next().unwrap().unwrap();
    worker
        .finish(&waiting, outcome(Verdict::Landed), true)
        .unwrap();
    let mut earliest_completed = None;
    for _ in 0..=ledger::KEEP_RECEIPTS {
        let job = queue.submit(|_| Ok(request("branch"))).unwrap();
        worker.next().unwrap().unwrap();
        std::fs::write(&job.log, b"fixture output").unwrap();
        worker.finish(&job, outcome(Verdict::Red), false).unwrap();
        earliest_completed.get_or_insert(job);
    }
    let earliest_completed = earliest_completed.unwrap();
    assert!(queue.lookup(interrupted.id).is_ok());
    assert!(queue.lookup(waiting.id).is_ok());
    let error = queue.lookup(earliest_completed.id).unwrap_err();
    assert!(error.cause.contains("expired"));
    assert!(!earliest_completed.log.exists());
    assert!(!earliest_completed.receipt_path().exists());
}

#[test]
fn promotion_recovery_requires_a_witness_for_the_exact_staged_job_and_commit() {
    let dir = fixture();
    let queue = queue(dir.path());
    let proved = queue.submit(|_| Ok(request("proved"))).unwrap();
    let unproved = queue.submit(|_| Ok(request("unproved"))).unwrap();
    let staged = outcome(Verdict::Landed);
    {
        let worker = queue.worker().unwrap();
        assert_eq!(worker.next().unwrap().unwrap(), proved);
        worker.stage(&proved, staged.clone()).unwrap();
        assert!(worker.stage(&proved, staged.clone()).is_err());
        let mut different = staged.clone();
        different.new_main = Some("different".to_owned());
        assert!(worker.finish(&proved, different, true).is_err());
    }
    {
        let worker = queue
            .worker_with_recovery(|job, candidate| *job == proved && *candidate == staged)
            .unwrap();
        let State::Finished(receipt) = queue.lookup(proved.id).unwrap() else {
            panic!("the witnessed promotion is terminal");
        };
        assert_eq!(receipt.outcome, staged);
        assert_eq!(receipt.postsubmit, PostsubmitState::Pending);
        assert_eq!(worker.next().unwrap().unwrap(), unproved);
        worker.stage(&unproved, staged.clone()).unwrap();
    }
    let worker = queue.worker_with_recovery(|job, _| *job == proved).unwrap();
    assert!(worker.next().unwrap().is_none());
    let State::Finished(receipt) = queue.lookup(unproved.id).unwrap() else {
        panic!("the unwitnessed promotion is terminal");
    };
    assert_eq!(receipt.outcome.verdict, Verdict::CouldNotRun);
    assert!(receipt.outcome.new_main.is_none());
}
