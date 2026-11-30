use super::*;
use crate::Store;
use crate::jobs::lifecycle::{Move, OwnedGrant};
use crate::model::Grant;
use std::time::{Duration, Instant};

fn run(name: &str) -> RunId {
    RunId::new(name).unwrap()
}

#[test]
fn fail_fast_preserves_only_the_verified_trigger_until_a_real_stop() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
    let invocation = ledger.register_invocation(run("run"), dir.path()).unwrap();
    let trigger = Registration {
        run: run("trigger"),
        seq: 7,
    };
    ledger
        .register_job(
            trigger.run.clone(),
            invocation.clone(),
            "view".into(),
            Instant::now() + Duration::from_secs(10),
        )
        .unwrap();
    ledger.ready_job(&trigger.run, &invocation).unwrap();
    {
        let a = ledger.admission().unwrap();
        ledger
            .advance_job(
                &a,
                &trigger.run,
                &invocation,
                Move::Grant(OwnedGrant {
                    registration: trigger.clone(),
                    grant: Grant {
                        threads: 1,
                        memory: 1 << 30,
                        at_ms: 0,
                        order: Some(8),
                    },
                }),
            )
            .unwrap();
        assert!(
            ledger
                .check_trigger(&a, &invocation, &Close::FailFast(trigger.clone()))
                .is_err()
        );
        ledger
            .advance_job(
                &a,
                &trigger.run,
                &invocation,
                Move::Reserve(&trigger, "view", "receipt"),
            )
            .unwrap();
        ledger
            .advance_job(
                &a,
                &trigger.run,
                &invocation,
                Move::Authorize(&trigger, "receipt"),
            )
            .unwrap();
        ledger
            .advance_job(
                &a,
                &trigger.run,
                &invocation,
                Move::Started(&trigger, "receipt"),
            )
            .unwrap();
        a.release().unwrap();
    }

    ledger
        .close_invocation(&invocation, Close::FailFast(trigger.clone()))
        .unwrap();
    assert!(!ledger.stops_job(&invocation, &trigger).unwrap());
    let reused = Registration {
        seq: trigger.seq + 1,
        ..trigger.clone()
    };
    assert!(ledger.stops_job(&invocation, &reused).unwrap());
    let a = ledger.admission().unwrap();
    assert!(ledger.require_open(&a, &invocation).is_err());
    a.release().unwrap();

    ledger
        .close_invocation(&invocation, Close::Stop("interrupt".into()))
        .unwrap();
    assert!(ledger.stops_job(&invocation, &trigger).unwrap());
    ledger
        .close_invocation(&invocation, Close::FailFast(trigger.clone()))
        .unwrap();
    assert!(ledger.stops_job(&invocation, &trigger).unwrap());
}

#[test]
fn coordinator_death_persists_a_fence_on_the_same_invocation() {
    let dir = tempfile::tempdir().unwrap();
    let v1 = Store::at(dir.path()).unwrap();
    let ledger = v1.activate_jobs().unwrap();
    let registration = ledger
        .register_invocation(run("parent"), dir.path())
        .unwrap();
    let mut coordinator = ledger.invocation(&registration).unwrap();

    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id();
    let birth = procs::start_of(pid).unwrap();
    let a = ledger.admission().unwrap();
    coordinator.coordinator = (pid, birth);
    let path = ledger.invocation_path(&registration.run);
    durable(
        &path,
        atomic::write(&path, &encode(&path, &coordinator).unwrap()).unwrap(),
    )
    .unwrap();
    assert!(ledger.require_open(&a, &registration).is_ok());
    a.release().unwrap();

    assert!(procs::signal_identity(pid, birth, rustix::process::Signal::KILL).unwrap());
    child.wait().unwrap();
    let a = ledger.admission().unwrap();
    assert!(
        ledger
            .require_open(&a, &registration)
            .unwrap_err()
            .cause
            .contains("coordinator is gone")
    );
    a.release().unwrap();
    let ledger = v1.activate_jobs().unwrap();
    let persisted = ledger.invocation(&registration).unwrap();
    assert_eq!(persisted.phase(), &Phase::Closing(Close::CoordinatorLost));
    assert_eq!(persisted.checkout_identity, coordinator.checkout_identity);
}

#[test]
fn a_replaced_checkout_refuses_further_work() {
    let dir = tempfile::tempdir().unwrap();
    let checkout = dir.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let ledger = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
    let registration = ledger
        .register_invocation(run("parent"), &checkout)
        .unwrap();
    std::fs::rename(&checkout, dir.path().join("old")).unwrap();
    std::fs::create_dir(&checkout).unwrap();
    let a = ledger.admission().unwrap();
    assert!(
        ledger
            .require_open(&a, &registration)
            .unwrap_err()
            .cause
            .contains("checkout changed identity")
    );
    let persisted = ledger.invocation(&registration).unwrap();
    assert!(matches!(persisted.phase(), Phase::Closing(Close::Stop(_))));
}
