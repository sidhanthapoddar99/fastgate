use super::*;
use crate::jobs::lifecycle::{Phase as JobPhase, Verdict};
use crate::machine::Machine;
use crate::store::Stage;
use crate::{Lease, Limits, Probe, Queue, Request, Wait};
use serde_json::{Value, json};

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
    invocation: Registration,
    id: RunId,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        Self {
            dir,
            store,
            invocation: Registration {
                run: RunId::new("old-invocation").unwrap(),
                seq: 55,
                ledger_root: None,
            },
            id: RunId::new("old-job").unwrap(),
        }
    }

    fn seed_invocation(&self, coordinator: (u32, u64), phase: &str) {
        let root = self.dir.path();
        let invocation: Invocation = serde_json::from_value(json!({
            "registration": self.invocation,
            "boot": boot_id().unwrap(),
            "coordinator": coordinator,
            "checkout": root,
            "checkout_identity": identity_now(root).unwrap(),
            "phase": { "phase": phase },
            "jobs": [self.id],
        }))
        .unwrap();
        self.store.write_invocation(&invocation).unwrap();
    }

    fn seed_job(&self, phase: Value) {
        let record = json!({
            "id": self.id,
            "invocation": self.invocation,
            "input": "sealed-view",
            "boot": boot_id().unwrap(),
            "deadline_ms": crate::model::boot_ms() + 60_000,
            "phase": phase,
        });
        std::fs::write(
            self.store.job_path(&self.id),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
    }

    fn grant(&self) -> Lease {
        let mut queue = Queue::new(
            self.store.clone(),
            Limits::from_config(&Default::default()).unwrap(),
        );
        queue.scopes = false;
        queue.probe = Probe::Fixed(Machine::fixed(8, 64 << 30, 64 << 30));
        queue
            .admit(
                Request::fixture(
                    self.id.clone(),
                    self.dir.path(),
                    "fixture",
                    "test",
                    1,
                    256 << 20,
                ),
                Wait::No,
                &mut |_| {},
            )
            .unwrap()
    }

    fn seed_granted_job(&self, lease: &Lease, phase: &str) {
        self.seed_job(json!({
            "phase": phase,
            "detail": {
                "registration": lease.registration(),
                "grant": lease.record().grant,
            },
        }));
    }

    fn assert_result(&self, verdict: impl FnOnce(&Verdict) -> bool) {
        let job = self.store.stored_job(&self.id).unwrap().unwrap();
        assert!(job.result().is_some_and(verdict), "{job:?}");
        assert_eq!(
            self.store.invocation(&self.invocation).unwrap().phase(),
            &Phase::Drained
        );
    }
}

#[test]
fn an_old_waiter_requires_its_exact_live_coordinator_and_checkout() {
    let fixture = Fixture::new();
    let coordinator = std::process::id();
    fixture.seed_invocation((coordinator, procs::start_of(coordinator).unwrap()), "open");
    fixture.seed_job(json!({ "phase": "waiting" }));
    assert!(
        fixture
            .store
            .invocation_open_for_ticket(&fixture.invocation)
            .unwrap()
    );
    assert!(fixture.store.require_run_id(&fixture.id).is_err());
    fixture.seed_invocation(
        (coordinator, procs::start_of(coordinator).unwrap() + 1),
        "open",
    );
    assert!(
        !fixture
            .store
            .invocation_open_for_ticket(&fixture.invocation)
            .unwrap()
    );
    fixture.store.recover_closed();
    fixture.assert_result(|result| matches!(result, Verdict::NotRun(_)));
}

#[test]
fn unpublished_older_grants_only_recover_after_the_physical_lease_retires() {
    let fixture = Fixture::new();
    let lease = fixture.grant();
    fixture.seed_invocation((u32::MAX, 1), "open");
    fixture.seed_granted_job(&lease, "publishing");
    let a = fixture.store.admission().unwrap();
    let mut launch = fixture.store.launch_record(&fixture.id).unwrap().unwrap();
    launch.boot_id = Some(boot_id().unwrap().to_owned());
    fixture
        .store
        .write_launch(&a, &fixture.id, &launch)
        .unwrap();
    a.release().unwrap();
    fixture.store.cleanup();
    assert!(matches!(
        fixture
            .store
            .stored_job(&fixture.id)
            .unwrap()
            .unwrap()
            .phase(),
        JobPhase::Publishing(_)
    ));
    lease.release().unwrap();
    let path = fixture.store.lease_path(&fixture.id);
    assert_eq!(
        crate::store::entries::liveness(&path),
        crate::store::Liveness::Dead
    );
    let launch = fixture.store.launch_record(&fixture.id).unwrap().unwrap();
    let job = fixture.store.stored_job(&fixture.id).unwrap().unwrap();
    let grant = job.publishing_or_granted().unwrap();
    assert!(launch.pristine_for(&grant.registration), "{launch:?}");
    fixture.store.recover_uncommitted_grant(&path).unwrap();
    fixture.store.cleanup();
    fixture.assert_result(|result| matches!(result, Verdict::NotRun(_)));
}

#[test]
fn a_retired_older_worker_recovers_as_unjudged() {
    let fixture = Fixture::new();
    let lease = fixture.grant();
    fixture.seed_invocation((u32::MAX, 1), "open");
    fixture.seed_granted_job(&lease, "running");
    let a = fixture.store.admission().unwrap();
    let mut launch = fixture.store.launch_record(&fixture.id).unwrap().unwrap();
    launch.stage = Stage::Ended;
    launch.ack = Some(format!("{}+retired.ack", fixture.id));
    fixture
        .store
        .write_launch(&a, &fixture.id, &launch)
        .unwrap();
    a.release().unwrap();
    lease.release().unwrap();
    fixture.store.cleanup();
    fixture.assert_result(|result| matches!(result, Verdict::Unjudged(_)));
}

#[test]
fn an_older_worker_with_uncertain_retirement_stays_charged() {
    let fixture = Fixture::new();
    let lease = fixture.grant();
    fixture.seed_invocation((u32::MAX, 1), "open");
    fixture.seed_granted_job(&lease, "running");
    let a = fixture.store.admission().unwrap();
    let mut launch = fixture.store.launch_record(&fixture.id).unwrap().unwrap();
    launch.stage = Stage::Running;
    fixture
        .store
        .write_launch(&a, &fixture.id, &launch)
        .unwrap();
    a.release().unwrap();
    lease.release().unwrap();
    fixture.store.cleanup();
    assert!(
        fixture
            .store
            .stored_job(&fixture.id)
            .unwrap()
            .unwrap()
            .result()
            .is_none()
    );
    assert!(
        fixture
            .store
            .scan()
            .unwrap()
            .damaged
            .iter()
            .any(|entry| { entry.lease && entry.run == fixture.id.as_str() })
    );
}
