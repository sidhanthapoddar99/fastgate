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

fn live_entry(run: &str) -> fastgate_schedule::schedule::Live {
    use fastgate_schedule::model::{Lease, Ticket};
    fastgate_schedule::schedule::Live {
        age_ms: 0,
        grown_ms: None,
        narrowed_at_ms: None,
        memory_now: None,
        held: 0,
        in_limits: 0,
        promised: None,
        cpu_threads: None,
        cpu_us: None,
        remaining_threads: None,
        slice: None,
        lease: Lease::fixture(Ticket::fixture(run, 1, 1 << 20), 1),
    }
}

fn retiring_scan(runs: &[&str], retiring: &[&str]) -> super::Scan {
    let mut scan = super::Scan::default();
    for run in runs {
        scan.leases.push(live_entry(run));
    }
    for run in retiring {
        scan.retiring
            .push(std::path::PathBuf::from(format!("leases/{run}.json")));
    }
    scan
}

#[test]
fn settle_retiring_does_not_wait_when_empty_alive_or_damaged() {
    use std::time::Duration;

    let mut damaged = retiring_scan(&["r1"], &["r1"]);
    damaged.damaged.push(super::damaged(
        std::path::Path::new("leases/bad.json"),
        true,
        "unreadable",
    ));
    let mut with_ticket = retiring_scan(&["r1"], &["r1"]);
    with_ticket
        .tickets
        .push(fastgate_schedule::model::Ticket::fixture("waiter", 1, 1));
    let cases = [
        ("empty", retiring_scan(&[], &[])),
        ("alive", retiring_scan(&["r1"], &[])),
        (
            "retiring beside alive",
            retiring_scan(&["r1", "r2"], &["r1"]),
        ),
        ("retiring beside damaged", damaged),
        ("retiring beside ticket", with_ticket),
    ];
    for (name, sample) in cases {
        let mut calls = 0;
        let out = super::settle_retiring(Duration::from_secs(5), Duration::from_millis(10), || {
            calls += 1;
            Ok(sample.clone())
        })
        .unwrap();
        assert_eq!(calls, 1, "{name} must return without sleeping");
        assert_eq!(out.runs(), sample.runs(), "{name}");
    }
}

#[test]
fn settle_retiring_waits_until_retiring_entries_clear_or_grace_ends() {
    use std::time::{Duration, Instant};

    let mut calls = 0;
    let cleared = super::settle_retiring(
        Duration::from_millis(200),
        Duration::from_millis(10),
        || {
            calls += 1;
            if calls < 3 {
                Ok(retiring_scan(&["r1", "r2"], &["r1", "r2"]))
            } else {
                Ok(retiring_scan(&[], &[]))
            }
        },
    )
    .unwrap();
    assert_eq!(calls, 3);
    assert_eq!(cleared.runs(), 0);

    let start = Instant::now();
    let mut stuck_calls = 0;
    let stuck =
        super::settle_retiring(Duration::from_millis(60), Duration::from_millis(10), || {
            stuck_calls += 1;
            Ok(retiring_scan(&["r1"], &["r1"]))
        })
        .unwrap();
    assert!(stuck_calls >= 2);
    assert!(start.elapsed() >= Duration::from_millis(55));
    assert_eq!(stuck.runs(), 1);
}

#[test]
fn settle_retiring_waits_out_a_vanished_run_job_after_its_grace() {
    use fastgate_base::process::{Alive, Birth, Identity};
    use fastgate_exec::isolation::job::presence::{Deaths, Recorded, presence};
    use fastgate_exec::isolation::job::query::{JobQuery, Opened};
    use std::time::{Duration, Instant};

    struct Vanished;
    impl JobQuery for Vanished {
        fn session(&self) -> Result<u32, String> {
            Ok(1)
        }
        fn launcher(&self, _: &Identity) -> Alive {
            Alive::No
        }
        fn open(&self, _: &str) -> Result<Opened, String> {
            Ok(Opened::Unopenable("gone".into()))
        }
    }

    let deaths = Deaths::default();
    let launcher = Identity {
        pid: 4242,
        birth: Birth::Windows { creation: 7 },
    };
    let job = Recorded {
        name: "Local\\fastgate-run-0",
        launcher: &launcher,
        session: 1,
        emptied: false,
    };
    let start = Instant::now();
    let test_grace = Duration::from_millis(60);
    // Shift each poll's reading by GRACE - test_grace so the real Deaths table expires at test_grace.
    let shift = fastgate_exec::isolation::job::presence::GRACE - test_grace;
    let mut calls = 0;
    let settled = super::settle_retiring(test_grace, Duration::from_millis(10), || {
        calls += 1;
        let now = if calls == 1 {
            start
        } else {
            Instant::now() + shift
        };
        match presence(&Vanished, job, &deaths, now) {
            Presence::Retiring => Ok(retiring_scan(&["r1"], &["r1"])),
            Presence::Absent => Ok(retiring_scan(&[], &[])),
            other => panic!("unexpected presence {other:?}"),
        }
    })
    .unwrap();
    assert!(calls >= 2);
    assert_eq!(settled.runs(), 0);
}
