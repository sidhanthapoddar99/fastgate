use super::{helper, serial};
use fast_gate_queue::jobs::invocation::Close;
use fast_gate_queue::jobs::lifecycle::{AdmittedJob, Handoff, Phase};
use fast_gate_queue::model::Registration;
use fast_gate_queue::store::JobLedger;
use fast_gate_queue::{Class, Ended, Launch, Queue, RunId};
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
    let (_, ledger, invocation, mut job) = admitted(dir.path());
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
    assert!(matches!(started.wait().unwrap().ended, Ended::Exited(exit) if exit.success()));
    assert!(dir.path().join("ran").is_file());
    assert_eq!(
        ledger.job(&run, &invocation).unwrap().phase(),
        &Phase::Running(job.grant())
    );
    assert!(
        job.launch("view", &argv, |_| panic!("replayed handoff"))
            .is_err()
    );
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
    assert!(matches!(
        started.wait().unwrap().ended,
        Ended::Cancelled(None)
    ));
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
    assert!(matches!(
        started.wait().unwrap().ended,
        Ended::Cancelled(Some(_))
    ));
}
