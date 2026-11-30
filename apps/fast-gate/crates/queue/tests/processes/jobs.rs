//! A real queue launcher must reopen the same active job ledger and retire its own lease.

use super::{helper, serial};
use fast_gate_queue::{Class, Ended, Launch, RunState, Wait};
use std::time::{Duration, Instant};

#[test]
fn an_activated_job_ledger_holds_the_real_lease_through_worker_retirement() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("private queue");
    std::fs::write(dir.path().join("meminfo"), "MemAvailable: 33554432 kB\n")
        .expect("fixed memory reading");
    let mut queue = helper::queue(dir.path());
    let legacy = queue.store.clone();
    let ledger = legacy.activate_jobs().expect("activate job ledger");
    queue.store = ledger.store().expect("verified v2 store");
    let request = helper::request("leaf", "p", Class::Suite, 1);
    let id = request.run.clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut lease = queue
        .admit(request, Wait::Until(deadline), &mut |_| {})
        .expect("job lease");

    assert_eq!(queue.store.state(&id).unwrap(), Some(RunState::Running));
    assert!(legacy.state(&id).unwrap().is_none());
    let Launch::Started(started) = lease
        .launch_with_memory_wait(
            &["touch".into(), "payload-ran".into()],
            fast_gate_queue::launch::StartWait::Until(deadline),
            |proc| {
                proc.current_dir(dir.path());
            },
        )
        .expect("the real launcher reopened v2")
    else {
        panic!("unexpected cancellation");
    };
    let finished = started.wait().expect("the owned tree retired");
    assert!(matches!(finished.ended, Ended::Exited(status) if status.success()));
    assert_eq!(finished.left, 0);
    assert!(dir.path().join("payload-ran").is_file());
    lease.release().expect("release the verified retirement");
    assert!(queue.store.state(&id).unwrap().is_none());
}

#[test]
fn only_the_waiting_job_gets_its_exact_physical_grant() {
    use fast_gate_queue::jobs::lifecycle::{Handoff, Phase};
    use fast_gate_queue::model::Registration;

    let _one = serial();
    let dir = tempfile::tempdir().expect("private queue");
    let mut queue = helper::queue(dir.path());
    let ledger = queue.store.activate_jobs().expect("activate job ledger");
    queue.store = ledger.store().expect("verified v2 store");
    let request = helper::request("leaf", "p", Class::Suite, 1);
    let id = request.run.clone();
    let invocation = Registration {
        run: fast_gate_queue::RunId::new("invocation").expect("invocation ID"),
        seq: 17,
    };
    let blocked = ledger
        .register_job(
            id.clone(),
            invocation.clone(),
            "sealed-input".into(),
            Instant::now() + Duration::from_secs(10),
        )
        .expect("register job");
    assert!(
        queue
            .admit_job(request.clone(), &blocked, &mut |_| {})
            .is_err()
    );
    let waiting = ledger.ready_job(&id, &invocation).expect("ready job");
    let fault = queue
        .admit(request.clone(), Wait::No, &mut |_| {})
        .expect_err("a legacy request cannot take a registered job's place");
    assert!(
        fault.cause.contains("reserved for an invocation job"),
        "{fault}"
    );
    let admitted = queue
        .admit_job(request.clone(), &waiting, &mut |_| {})
        .expect("admit the ready job");
    assert_eq!(queue.store.state(&id).unwrap(), Some(RunState::Running));
    assert_eq!(
        ledger.job(&id, &invocation).unwrap().phase(),
        &Phase::Admitted {
            lease: admitted.grant(),
            handoff: Handoff::Pending,
        }
    );
    assert!(queue.admit_job(request, &waiting, &mut |_| {}).is_err());
}
