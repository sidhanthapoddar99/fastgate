use super::{helper, serial};
use fast_gate_queue::jobs::invocation::Close;
use fast_gate_queue::jobs::lifecycle::{AdmittedJob, Handoff, Phase, Verdict};
use fast_gate_queue::model::Registration;
use fast_gate_queue::store::JobLedger;
use fast_gate_queue::{Class, Ended, Launch, Queue, RunId, RunState};
use std::path::Path;
use std::time::{Duration, Instant};

fn admitted(root: &Path) -> (Queue, JobLedger, Registration, AdmittedJob) {
    std::fs::write(root.join("meminfo"), "MemAvailable: 33554432 kB\n").unwrap();
    let mut q = helper::queue(root);
    q.scopes = false;
    let ledger = q.store.activate_jobs().unwrap();
    q.store = ledger.store().unwrap();
    let invocation = ledger
        .register_invocation(RunId::new("invocation").unwrap(), root)
        .unwrap();
    let mut request = helper::request("leaf", "p", Class::Suite, 1);
    request.worktree = root.to_path_buf();
    let id = request.run.clone();
    ledger
        .register_job(
            id.clone(),
            invocation.clone(),
            "view".into(),
            Instant::now() + Duration::from_secs(20),
        )
        .unwrap();
    let ready = ledger.ready_job(&id, &invocation).unwrap();
    let lease = q.admit_job(request, &ready, &mut |_| {}).unwrap();
    (q, ledger, invocation, lease)
}

#[test]
fn the_live_launcher_checks_the_input_and_consumes_one_handoff() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (queue, ledger, invocation, mut job) = admitted(dir.path());
    let run = job.grant().registration.run;
    let argv = ["touch".into(), dir.path().join("ran").into_os_string()];
    assert!(
        job.launch("other-view", &argv, |_| panic!("foreign view"))
            .is_err()
    );
    assert!(matches!(
        ledger.job(&run, &invocation).unwrap().phase(),
        Phase::Admitted {
            handoff: Handoff::Pending,
            ..
        }
    ));

    let Launch::Started(started) = job.launch("view", &argv, |_| {}).unwrap() else {
        panic!("unexpected cancellation");
    };
    helper::command_pid(&started);
    assert!(
        job.launch("view", &argv, |_| panic!("replayed handoff"))
            .is_err()
    );
    let launch = queue.store.launch_record(&run).unwrap().unwrap();
    let ack = queue.store.root().join("launch").join(launch.ack.unwrap());
    let retired = job.retire(*started).expect("exact worker retirement");
    assert!(matches!(retired.finished().ended, Ended::Exited(exit) if exit.success()));
    assert!(dir.path().join("ran").is_file());
    assert_eq!(
        (
            ack.is_file(),
            queue.store.state(&run).unwrap(),
            ledger.job(&run, &invocation).unwrap().result().cloned(),
            ledger.drain_invocation(&invocation).is_err(),
        ),
        (true, Some(RunState::Running), None, true),
        "the receipt and lease stay with the unsettled job",
    );

    let completed = retired
        .finish(Verdict::Pass)
        .expect("publish judged result");
    assert_eq!(completed.result(), Some(&Verdict::Pass));
    assert!(
        !ack.exists(),
        "a durable verdict releases the launch evidence"
    );
    assert_eq!(ledger.job(&run, &invocation).unwrap(), completed);
    assert!(queue.store.state(&run).unwrap().is_none());
    ledger.drain_invocation(&invocation).unwrap();
}

#[test]
fn closing_a_reserved_but_memory_blocked_handoff_keeps_the_payload_gated() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (q, ledger, invocation, mut job) = admitted(dir.path());
    let run = job.grant().registration.run;
    let marker = dir.path().join("ran");
    let Launch::Started(started) = job
        .launch(
            "view",
            &["touch".into(), marker.clone().into_os_string()],
            |cmd| {
                cmd.env("FGQ_LOWER_MEMORY_AT_HANDOFF", &q.meminfo);
            },
        )
        .unwrap()
    else {
        panic!("unexpected pre-launch cancellation");
    };
    let record = q.store.launch_record(&run).unwrap().unwrap();
    let receipt = q.store.root().join("launch").join(record.ack.unwrap());
    super::super::supervise::await_receipt(&receipt, |line| line == "waiting-memory");
    assert!(matches!(
        ledger.job(&run, &invocation).unwrap().phase(),
        Phase::Admitted {
            handoff: Handoff::Reserved(_),
            ..
        }
    ));
    ledger
        .close_invocation(&invocation, Close::Stop("test closes first".into()))
        .unwrap();
    let retired = job.retire(*started).expect("verified non-start");
    assert!(matches!(retired.finished().ended, Ended::Cancelled(None)));
    let closed = retired.finish(Verdict::Pass).unwrap();
    assert!(matches!(closed.result(), Some(Verdict::NotRun(_))));
    assert!(!marker.exists());
}

#[test]
fn a_handoff_that_won_can_only_be_stopped_as_started() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (_, ledger, invocation, mut job) = admitted(dir.path());
    let Launch::Started(started) = job
        .launch("view", &["sleep".into(), "30".into()], |_| {})
        .unwrap()
    else {
        panic!("unexpected pre-launch cancellation");
    };
    helper::command_pid(&started);
    ledger
        .close_invocation(&invocation, Close::Stop("test closes after exec".into()))
        .unwrap();
    let retired = job.retire(*started).expect("verified stop");
    assert!(matches!(
        retired.finished().ended,
        Ended::Cancelled(Some(_))
    ));
    let closed = retired.finish(Verdict::Pass).unwrap();
    assert!(matches!(closed.result(), Some(Verdict::Stopped(_))));
}

#[test]
fn an_unreadable_retirement_cannot_publish_any_worker_verdict() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (q, ledger, invocation, mut job) = admitted(dir.path());
    let run = job.grant().registration.run;
    let Launch::Started(started) = job.launch("view", &["true".into()], |_| {}).unwrap() else {
        panic!("unexpected cancellation");
    };
    helper::command_pid(&started);
    let record = q.store.launch_record(&run).unwrap().unwrap();
    let receipt = q.store.root().join("launch").join(record.ack.unwrap());
    std::fs::write(&receipt, "bad receipt").unwrap();
    let fault = job.retire(*started).expect_err("no verified retirement");
    assert!(fault.cause.contains("acknowledgement"), "{fault}");
    assert!(ledger.job(&run, &invocation).unwrap().result().is_none());
}

#[test]
fn a_closed_grant_with_no_launch_gets_a_verified_non_start() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (q, ledger, invocation, mut job) = admitted(dir.path());
    let run = job.grant().registration.run;
    ledger
        .close_invocation(&invocation, Close::Stop("before launch".into()))
        .unwrap();
    assert!(matches!(
        job.launch("view", &["true".into()], |_| panic!("closed"))
            .unwrap(),
        Launch::Cancelled
    ));
    assert_eq!(q.store.state(&run).unwrap(), Some(RunState::Running));
    let done = job.finish_unstarted("before launch".into()).unwrap();
    assert_eq!(
        done.result(),
        Some(&Verdict::NotRun("before launch".into()))
    );
    assert!(q.store.state(&run).unwrap().is_none());
}
