//! A charged service outlives the worker, leaving its CPU and copy places free.
use super::*;
use fastgate_schedule::model::{self, Ticket};
use std::time::Duration;

const KEY: &str = "warm-mail";
const COST: u64 = 1 << 30;

fn borrower(store: &Store, name: &str) -> Lease {
    borrower_with_count(store, name, 1)
}

fn borrower_with_count(store: &Store, name: &str, count: u64) -> Lease {
    let mut ticket = Ticket::fixture(name, 2, COST * 3);
    for i in 1..count {
        ticket.ask.shared_memory.insert(format!("second-{i}"), COST);
    }
    (ticket.who.pid, ticket.who.pid_start) = crate::machine::procs::this_process().unwrap();
    ticket.who.boot_id = Some(crate::store::boot_id().unwrap().to_owned());
    ticket.ask.shared_memory.insert(KEY.into(), COST);
    ticket.ask.slots.insert(
        "copy".into(),
        model::Slot {
            count: 2,
            capacity: 3,
            per_thread: false,
        },
    );
    let guard = store.admission().unwrap();
    ticket.seq = store.next_seq(&guard).unwrap();
    let record = model::Lease::fixture(ticket, 2);
    let file = store.write_lease(&guard, &record).unwrap();
    drop(guard);
    let queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    let mut lease = Lease::held(&queue, record, file, Duration::ZERO, 1);
    lease.slice = Some(crate::scope::Slice::for_run(lease.run()));
    lease.reserve_external_memory(COST * count).unwrap();
    lease
}

#[test]
fn kept_generation_holds_only_its_own_memory_until_verified_release() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let charge = first.claim_kept_service(KEY).unwrap().unwrap();
    charge.change(None, Some("release")).unwrap();
    drop(charge);
    let machine = model::Machine::fixed(8, 16 * COST, 16 * COST);
    let budget = model::Limits::fixture(1).budget(&machine).unwrap();
    let free = |l: &[fastgate_schedule::schedule::Live]| {
        fastgate_schedule::schedule::build_memory_room(&budget, &machine, l)
    };
    assert_eq!(free(&store.scan().unwrap().leases), free(&[]) - 3 * COST);
    first.release().unwrap();
    let scan = store.scan().unwrap();
    assert_eq!(scan.leases.len(), 1);
    let service = &scan.leases[0];
    assert_eq!(service.charged_threads(), 0);
    assert_eq!(service.charged(), COST);
    assert_eq!(free(&scan.leases), free(&[]) - COST);
    assert!(service.lease.ticket.ask.slots.is_empty());
    let owner = service.lease.ticket.registration();
    let (guard, handles) = store.claim_service_recovery(&owner).unwrap().unwrap();
    assert_eq!(handles, BTreeSet::from(["release".into()]));
    store.services_retired(&owner, &handles).unwrap();
    drop(guard);
    assert!(store.scan().unwrap().leases.is_empty());
}

#[test]
fn kept_generation_has_one_owner_and_recovers_by_exact_registration() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let second = borrower(&store, "two");
    assert!(first.claim_kept_service("not-funded").is_err());
    let charge = first.claim_kept_service(KEY).unwrap().unwrap();
    assert!(second.claim_kept_service(KEY).unwrap().is_none());
    let initial = charge.registration().clone();
    charge.change(None, Some("intent")).unwrap();
    assert!(store.claim_service_recovery(&initial).unwrap().is_none());
    drop(charge);
    let peer = second.claim_kept_service(KEY).unwrap().unwrap();
    assert_eq!(peer.registration(), &initial);
    assert_eq!(peer.initial(), Some("intent"));
    assert!(peer.change(Some("unknown"), None).is_err());
    peer.change(Some("intent"), Some("ready")).unwrap();
    peer.change(Some("ready"), None).unwrap();
    drop(peer);
    let again = first.claim_kept_service(KEY).unwrap().unwrap();
    assert_ne!(again.registration(), &initial);
    again.change(None, Some("next")).unwrap();
    drop(again);
    assert!(store.claim_service_recovery(&initial).unwrap().is_none());
    assert!(
        store
            .services_retired(&initial, &BTreeSet::from(["next".into()]))
            .is_err()
    );
    let peer = second.claim_kept_service(KEY).unwrap().unwrap();
    assert_eq!(peer.initial(), Some("next"));
    peer.change(Some("next"), None).unwrap();
}

#[test]
fn kept_generation_reclaims_an_owner_dropped_before_its_first_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let other = borrower(&store, "two");
    let pending = first.claim_kept_service(KEY).unwrap().unwrap();
    let seen = pending.registration().clone();
    assert!(other.claim_kept_service(KEY).unwrap().is_none());
    let guard = store.admission().unwrap();
    // The holder can unlock just after the other caller saw a live file.
    assert_eq!(
        store.lease_liveness(&store.lease_path(&seen.run)),
        Liveness::Alive
    );
    drop(pending);
    let next = other
        .reclaim_kept(&guard, seen.clone(), COST)
        .unwrap()
        .unwrap();
    assert_ne!(next.registration(), &seen);
    assert!(next.initial().is_none());
}

#[test]
fn kept_generation_is_recoverable_after_project_cancel_and_not_a_cancel_target() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let charge = first.claim_kept_service(KEY).unwrap().unwrap();
    charge.change(None, Some("release")).unwrap();
    let owner = charge.registration().clone();
    drop(charge);
    first.release().unwrap();
    let worker = borrower(&store, "worker");
    let queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    let cancelled = queue.cancel_project("p").unwrap();
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0].run, *worker.run());
    let error = queue.cancel(&owner.run).unwrap_err();
    assert!(error.cause.contains("resources gc"), "{error:?}");
    assert!(!store.cancelled(&owner).unwrap());
    assert!(store.cancelled(&worker.registration()).unwrap());
    let (_locked, receipts) = store.claim_service_recovery(&owner).unwrap().unwrap();
    assert_eq!(receipts, BTreeSet::from(["release".into()]));
}

#[test]
fn kept_generation_detects_a_pin_abandoned_without_a_write_event() {
    use fastgate_base::fs::flock::FileLock;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    first.register_service("abandoned".into()).unwrap();
    let path = store.lease_path(first.run());
    let requester = first.registration();
    first.release().unwrap();
    let file = std::fs::File::open(&path).unwrap();
    let held = std::cell::Cell::new(Some(FileLock::exclusive(file).unwrap()));
    let end = std::time::Instant::now() + Duration::from_secs(2);
    let reason = store
        .wait_for_service_return(
            &requester,
            ("other", "abandoned"),
            end,
            &|owner| {
                assert_eq!(*owner, requester);
                drop(store.admission().unwrap());
                Err("abandoned copy".into())
            },
            &|| {
                // An exit drops the lock without writing a new receipt.
                drop(held.take());
                false
            },
        )
        .unwrap_err();
    assert!(reason.contains("abandoned copy"), "{reason}");
}

#[test]
fn kept_generation_breaks_opposite_pin_order_before_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower_with_count(&store, "older", 2);
    let next = borrower_with_count(&store, "younger", 2);
    first.register_service("pin/x".into()).unwrap();
    next.register_service("pin/y".into()).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(1);
    let why = store
        .wait_for_service_return(
            &next.registration(),
            ("pin/", "pin/x"),
            end,
            &|_| unreachable!(),
            &|| false,
        )
        .unwrap_err();
    assert!(why.contains("conflicting"), "{why}");
    let peer = std::cell::Cell::new(Some(next));
    store
        .wait_for_service_return(
            &first.registration(),
            ("pin/", "pin/y"),
            end,
            &|_| unreachable!(),
            &|| {
                if let Some(peer) = peer.take() {
                    peer.change_service("pin/y", 1, Some("pin/y"), None)
                        .unwrap();
                }
                false
            },
        )
        .unwrap();
}

#[test]
fn kept_generation_allows_waiting_for_an_older_single_service_borrower() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let next = borrower(&store, "two");
    first.register_service("pin/x".into()).unwrap();
    next.register_service("pin/z".into()).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(2);
    let peer = std::cell::Cell::new(Some(first));
    store
        .wait_for_service_return(
            &next.registration(),
            ("pin/", "pin/x"),
            end,
            &|_| unreachable!(),
            &|| {
                if let Some(peer) = peer.take() {
                    peer.change_service("pin/x", 1, Some("pin/x"), None)
                        .unwrap();
                }
                false
            },
        )
        .unwrap();
}

#[test]
fn kept_generation_reads_a_single_registration_during_turnover() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let worker = borrower(&store, "owner");
    let service = worker.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("old")).unwrap();
    let old = service.registration().clone();
    drop(service);
    let guard = store.admission().unwrap();
    let (enter, entered) = std::sync::mpsc::channel();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let read = &store;
        s.spawn(move || {
            enter.send(()).unwrap();
            tx.send(read.registered_services()).unwrap();
        });
        entered.recv().unwrap();
        let early = rx.recv_timeout(Duration::from_millis(150));
        let mut record = store.registered_launch(&old).unwrap();
        record.external_services.clear();
        store.write_launch(&guard, &old.run, &record).unwrap();
        drop(guard);
        assert!(
            early.is_err(),
            "observed a retiring lease before its admission commit"
        );
        assert!(rx.recv().unwrap().unwrap().is_empty());
    });
}

#[test]
fn a_blocked_ticket_rechecks_a_transient_recovery_miss_and_stays_live() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let first = borrower(&store, "first");
    first.register_service("return".into()).unwrap();
    first.release().unwrap();
    let home = fastgate_store::Home::open(&fastgate_store::Located {
        path: dir.path().join("home"),
        source: fastgate_store::Source::Variable,
    })
    .unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(2, 16 * COST, 16 * COST));
    queue.reclaim_services = Some((home, |store, home, ticket, _, _| {
        if std::fs::create_dir(home.root().join("attempted")).is_ok() {
            return Ok(false);
        }
        let (_send, wait) = std::sync::mpsc::channel::<()>();
        let _ = wait.recv_timeout(Duration::from_millis(crate::store::STALL_MS + 200));
        assert!(
            store.scan()?.tickets.iter().any(|t| t.run == ticket.run),
            "ticket stalled during cleanup"
        );
        let (reg, keys) = store.abandoned_services()?.pop().unwrap();
        let (_guard, _) = store.claim_service_recovery(&reg)?.unwrap();
        store.services_retired(&reg, &keys)?;
        Ok(true)
    }));
    let req = crate::ticket::fixture(
        fastgate_base::RunId::new("contender").unwrap(),
        dir.path(),
        "p",
        "work",
        1,
        COST,
    );
    let end = std::time::Instant::now() + Duration::from_secs(9);
    queue
        .admit(req, fastgate_schedule::Wait::Until(end), &mut |_| {})
        .unwrap()
        .release()
        .unwrap();
}

#[test]
fn kept_generation_cleanup_can_free_the_memory_a_starved_waiter_needs() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "first");
    let service = first.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("release")).unwrap();
    let owner = service.registration().clone();
    drop(service);
    first.release().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    let mut ticket = Ticket::fixture("waiter", 1, 7 * COST + COST / 2);
    (ticket.who.pid, ticket.who.pid_start) = crate::machine::procs::this_process().unwrap();
    ticket.who.boot_id = Some(crate::store::boot_id().unwrap().to_owned());
    ticket.policy.starve_after_ms = 0;
    let guard = store.admission().unwrap();
    ticket.seq = store.next_seq(&guard).unwrap();
    let _holder = store.write_ticket(&guard, &ticket).unwrap();
    drop(guard);
    let (_lock, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let helper = queue
        .admit_service_cleanup(&owner, COST / 4, "marker".into(), dir.path(), dir.path())
        .unwrap();
    assert!(
        queue
            .cancel_project("p")
            .unwrap()
            .iter()
            .all(|c| &c.run != helper.run())
    );
    assert!(
        queue
            .cancel(helper.run())
            .unwrap_err()
            .cause
            .contains("cleanup")
    );
}

#[test]
fn kept_generation_release_debits_the_capture_manager() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let first = borrower(&store, "starter");
    let service = first.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("release")).unwrap();
    let owner = service.registration().clone();
    drop(service);
    first.release().unwrap();
    let (_guard, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    queue.cgroups.clear();
    let parent = dir.path().join("manager");
    std::fs::create_dir(&parent).unwrap();
    std::fs::write(parent.join("memory.max"), (COST / 2).to_string()).unwrap();
    std::fs::write(parent.join("memory.current"), (COST * 3 / 8).to_string()).unwrap();
    std::fs::write(parent.join("memory.stat"), "inactive_file 0").unwrap();
    let grant =
        || queue.admit_service_cleanup(&owner, COST / 4, "cleanup".into(), dir.path(), &parent);
    assert!(
        grant().is_err(),
        "release exceeded the sibling manager limit"
    );
    std::fs::write(parent.join("memory.current"), "0").unwrap();
    let lease = grant().unwrap();
    assert!(lease.record().ticket.bounds.contains(&parent));
    queue.cgroups.push(parent);
    let req = crate::ticket::fixture(
        fastgate_base::RunId::new("rival").unwrap(),
        dir.path(),
        "p",
        "work",
        1,
        COST / 2,
    );
    assert!(
        queue
            .admit(req, fastgate_schedule::Wait::No, &mut |_| {})
            .is_err()
    );
}

#[test]
fn kept_generation_cannot_launch_after_an_incomplete_helper_flush() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let first = borrower(&store, "starter");
    let service = first.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("release")).unwrap();
    let owner = service.registration().clone();
    drop(service);
    first.release().unwrap();
    let (_guard, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    queue.cgroups.clear();
    let (result, resume) = crate::stalls::with(crate::stalls::Point::LeaseFlush, || {
        queue.admit_service_cleanup(&owner, COST / 4, "cleanup".into(), dir.path(), dir.path())
    });
    resume.release();
    assert!(result.is_err());
    let scan = store.scan().unwrap();
    assert!(scan.damaged.is_empty());
    assert_eq!(store.registered_services().unwrap().len(), 1);
}

#[test]
fn kept_generation_waiters_rescan_when_one_claims_the_retired_slice() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "initial");
    first.register_service("copy:A".into()).unwrap();
    let owner = first.registration();
    first.release().unwrap();
    let (claim, keys) = store.claim_service_recovery(&owner).unwrap().unwrap();
    // The second collector arrives after both stopped the same empty
    // slice, while the first holds the stop command open.
    let observed = store.after_service_slice(&owner).unwrap();
    assert!(observed.is_empty());
    assert!(store.claim_service_recovery(&owner).unwrap().is_none());
    let b = borrower(&store, "second");
    let c = borrower(&store, "third");
    let wait = |requester: Registration, signal: std::sync::mpsc::SyncSender<()>| {
        let signal = std::cell::Cell::new(Some(signal));
        store
            .wait_for_service_return(
                &requester,
                ("copy:", "copy:A"),
                std::time::Instant::now() + Duration::from_secs(5),
                &|_| panic!("duplicate stop"),
                &|| {
                    if let Some(sender) = signal.take() {
                        sender.send(()).unwrap();
                    }
                    false
                },
            )
            .unwrap();
    };
    std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let first = tx.clone();
        let one = b.registration();
        let two = c.registration();
        s.spawn(move || wait(one, first));
        s.spawn(move || wait(two, tx));
        rx.recv().unwrap();
        rx.recv().unwrap();
        store.services_retired(&owner, &keys).unwrap();
        drop(claim);
    });
    b.release().unwrap();
    c.release().unwrap();
}
