//! One test per row of the occupancy table. A held lock never reads presence.
use super::{Presence, occupies};
use crate::store::Liveness;

fn unread() -> Presence {
    panic!("a held lock's lease is never asked for its processes")
}

#[test]
fn held() {
    assert_eq!(occupies(true, unread), Liveness::Alive);
}

#[test]
fn free_present() {
    assert_eq!(occupies(false, || Presence::Present), Liveness::Alive);
}

#[test]
fn free_retiring() {
    assert_eq!(occupies(false, || Presence::Retiring), Liveness::Retiring);
}

#[test]
fn free_unknown() {
    assert_eq!(
        occupies(false, || Presence::Unknown("unread".into())),
        Liveness::Unknown("unread".into())
    );
}

#[test]
fn free_absent() {
    assert_eq!(occupies(false, || Presence::Absent), Liveness::Dead);
}

#[test]
fn a_supplemental_claim_finds_its_parents_emptied_proof_for_a_run_job() {
    use crate::store::{LaunchRecord, Stage, Store};
    use fastgate_base::process::{Alive, Birth, Identity};
    use fastgate_exec::isolation::job::presence::{Deaths, Recorded, presence};
    use fastgate_exec::isolation::job::query::{JobQuery, Opened};
    use fastgate_exec::isolation::job::{emptied, run_job_name};
    use std::time::Instant;

    struct DeadJob;
    impl JobQuery for DeadJob {
        fn session(&self) -> Result<u32, String> {
            Ok(1)
        }
        fn launcher(&self, _: &Identity) -> Alive {
            Alive::No
        }
        fn open(&self, _: &str) -> Result<Opened, String> {
            Ok(Opened::Unopenable("not found".into()))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let launcher = Identity {
        pid: 4242,
        birth: Birth::Windows { creation: 7 },
    };
    let name = run_job_name("parent.1", &"0".repeat(32));
    let mut parent = LaunchRecord::admitted();
    parent.stage = Stage::Ended;
    parent.ack = Some("parent+1.ack".into());
    #[cfg(windows)]
    {
        parent.unit = Some(fastgate_exec::isolation::handle::Handle::Job {
            name: name.clone(),
            launcher: launcher.clone(),
            session: 1,
        });
    }
    let proof = store.ledger_of(&parent).expect("parent ledger");
    emptied::write(&proof, &launcher).expect("write emptied proof");

    let claim = LaunchRecord::for_supplemental_claim(parent, 99);
    assert_eq!(claim.ack, None, "a supplemental claim has no launch ack");
    let claim_ledger = store.ledger_of(&claim);
    let proved = claim_ledger
        .as_deref()
        .is_some_and(|file| emptied::read_for(file, &launcher));
    let got = presence(
        &DeadJob,
        Recorded {
            name: &name,
            launcher: &launcher,
            session: 1,
            emptied: proved,
        },
        &Deaths::default(),
        Instant::now(),
    );
    assert_eq!(got, Presence::Absent);
}

#[cfg(windows)]
#[test]
fn a_windows_supplemental_claim_reads_dead_when_its_parent_proved_the_job_empty() {
    use crate::store::{LaunchRecord, Stage, Store};
    use fastgate_base::process::{Birth, Identity};
    use fastgate_exec::isolation::handle::Handle;
    use fastgate_exec::isolation::job::{emptied, run_job_name};
    use fastgate_schedule::model::{Lease, Ticket};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    // PID 4 with creation 1 cannot match any live launcher process on Windows.
    let launcher = Identity {
        pid: 4,
        birth: Birth::Windows { creation: 1 },
    };
    let parent_lease = Lease::fixture(Ticket::fixture("parent", 1, 1 << 20), 1);
    let mut parent = LaunchRecord::for_ticket(&parent_lease.ticket);
    parent.stage = Stage::Ended;
    parent.ack = Some("parent+1.ack".into());
    parent.unit = Some(Handle::Job {
        name: run_job_name("parent.1", &"0".repeat(32)),
        launcher: launcher.clone(),
        session: 1,
    });
    emptied::write(&store.ledger_of(&parent).unwrap(), &launcher).unwrap();

    let mut claim_ticket = Ticket::fixture("claim", 0, 0);
    claim_ticket.seq = 2;
    let claim_lease = Lease::fixture(claim_ticket, 0);
    let claim = LaunchRecord::for_supplemental_claim(parent.clone(), claim_lease.ticket.seq);

    let admission = store.admission().unwrap();
    let held_parent = store
        .write_lease_with_launch(&admission, &parent_lease, &parent)
        .unwrap();
    let held_claim = store
        .write_lease_with_launch(&admission, &claim_lease, &claim)
        .unwrap();
    admission.release().unwrap();
    held_parent.release().unwrap();
    held_claim.release().unwrap();

    let scan = store.scan().unwrap();
    assert_eq!(scan.runs(), 0, "both parent and claim must read dead");
    assert_eq!(scan.dead.len(), 2);
}

#[test]
fn reclaiming_a_parent_keeps_its_witness_until_its_supplemental_claim_is_reclaimed() {
    use crate::store::{LaunchRecord, Stage, Store};
    use fastgate_schedule::model::{Lease, Ticket};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let parent_lease = Lease::fixture(Ticket::fixture("parent", 1, 1 << 20), 1);
    let mut parent = LaunchRecord::for_ticket(&parent_lease.ticket);
    parent.stage = Stage::Ended;
    parent.ack = Some("parent+1.ack".into());

    let mut claim_ticket = Ticket::fixture("claim", 0, 0);
    claim_ticket.seq = 2;
    let claim_lease = Lease::fixture(claim_ticket, 0);
    let claim = LaunchRecord::for_supplemental_claim(parent.clone(), claim_lease.ticket.seq);

    let witness = store.ledger_of(&parent).expect("parent witness");
    std::fs::create_dir_all(witness.parent().unwrap()).unwrap();
    std::fs::write(&witness, "emptied 4242 7\n").unwrap();

    let admission = store.admission().unwrap();
    let held_parent = store
        .write_lease_with_launch(&admission, &parent_lease, &parent)
        .unwrap();
    let held_claim = store
        .write_lease_with_launch(&admission, &claim_lease, &claim)
        .unwrap();
    admission.release().unwrap();
    held_parent.release().unwrap();
    held_claim.release().unwrap();

    let admission = store.admission().unwrap();
    store
        .reclaim(&admission, &[store.lease_path(parent_lease.run())])
        .unwrap();
    assert!(
        witness.exists(),
        "the witness stays while a supplemental claim still names it"
    );

    store
        .reclaim(&admission, &[store.lease_path(claim_lease.run())])
        .unwrap();
    assert!(
        !witness.parent().unwrap().exists(),
        "once the last lease naming it is reclaimed, the witness folder goes"
    );
}
