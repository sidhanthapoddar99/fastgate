use super::*;
use crate::{Probe, Queue, Store};
use model::{Machine, Ticket};
use std::sync::mpsc;
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn running(store: &Store) -> (Lease, Queue) {
    let mut q = Queue::new(store.clone(), model::Limits::fixture(GIB / 4));
    q.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    let mut ticket = Ticket::fixture("run", 8, GIB);
    ticket.ask.threads_min = 1;
    let record = model::Lease::fixture(ticket, 1);
    let admission = store.admission().unwrap();
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    let file = store
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    let lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    (lease, q)
}

#[test]
fn a_waiter_goes_first_and_its_departure_wakes_growth_without_a_timer() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, q) = running(&store);
    let ticket = Ticket::fixture("waiter", 8, GIB);
    let held = store
        .write_ticket(&store.admission().unwrap(), &ticket)
        .unwrap();
    let (send, receive) = mpsc::channel();
    let events = lease
        .subscribe(q, 8, move || {
            let _ = send.send(());
        })
        .unwrap();
    assert_eq!(events.grow(&lease, 1, 6).unwrap(), 1);
    drop(held);
    receive
        .recv_timeout(Duration::from_secs(5))
        .expect("release notification");
    assert_eq!(events.grow(&lease, 1, 6).unwrap(), 6);
    let scan = store.scan().unwrap();
    let live = scan.registered(&lease.registration()).unwrap();
    assert_eq!(live.charged_threads(), 6);
    assert_eq!(live.lease.grant.memory, GIB);
    let original = store
        .read_lease(&store.lease_path(lease.run()))
        .unwrap()
        .unwrap();
    assert_eq!(original.grant.threads, 1);
    lease.narrow(3).unwrap();
    assert_eq!(store.scan().unwrap().leases[0].charged_threads(), 3);
    assert_eq!(events.grow(&lease, 3, 8).unwrap(), 3);
}

#[test]
fn an_expansion_cannot_follow_a_reused_name_or_exceed_its_funded_limit() {
    let mut ticket = Ticket::fixture("run", 8, 4 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.grow = Some(model::Growth {
        per_thread: 2 * GIB,
        most: 16 * GIB,
    });
    let mut launch = LaunchRecord::for_ticket(&ticket);
    let mut lease = model::Lease::fixture(ticket, 1);
    launch.expanded_threads = Some(3);
    assert!(launch.apply_width(&mut lease).is_err());
    launch.expanded_threads = Some(2);
    lease.ticket.seq += 1;
    launch.apply_width(&mut lease).unwrap();
    assert_eq!(lease.grant.threads, 1);
}

fn bad_peer(store: &Store, bad_width: bool) -> crate::store::LeaseFile {
    let ticket = Ticket::fixture("bad", 2, GIB);
    let lease = model::Lease::fixture(ticket, 1);
    let admission = store.admission().unwrap();
    let mut record = LaunchRecord::for_ticket(&lease.ticket);
    if bad_width {
        record.expanded_threads = Some(3);
    } else {
        record.registered = Some(lease.ticket.seq + 1);
    }
    store
        .write_lease_with_launch(&admission, &lease, &record)
        .unwrap()
}

#[test]
fn an_unrelated_damaged_entry_withholds_only_the_extra_threads() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, q) = running(&store);
    let _peer = bad_peer(&store, false);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert!(store.scan().unwrap().require_complete().is_err());
    assert_eq!(events.grow(&lease, 1, 8).unwrap(), 1);
}

#[test]
fn invalid_expansion_leaves_other_registrations_visible_but_blocks_admission() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, _) = running(&store);
    let _peer = bad_peer(&store, true);
    let scan = store.scan().expect("the rest of the queue is readable");
    assert!(scan.registered(&lease.registration()).is_some());
    assert_eq!(scan.damaged.len(), 1);
    assert_eq!(scan.damaged[0].run, "bad");
    assert!(scan.damaged[0].lease);
    assert!(scan.require_complete().is_err());
}

#[test]
fn capacity_notices_ignore_reads_and_heartbeats_but_wake_on_peer_releases() {
    use notify::event::{CreateKind, RemoveKind, RenameMode};
    use std::path::Path;
    let wakes = |kind, path: &str| {
        changed(
            &Event::new(kind).add_path(path.into()),
            Path::new("leases/own.run"),
        )
    };
    let modify = EventKind::Modify(ModifyKind::Any);
    let rename = EventKind::Modify(ModifyKind::Name(RenameMode::To));
    let remove = EventKind::Remove(RemoveKind::File);
    let create = EventKind::Create(CreateKind::File);
    let close = |mode| EventKind::Access(AccessKind::Close(mode));
    assert!(!wakes(modify, "tickets/peer.json"));
    assert!(!wakes(
        EventKind::Access(AccessKind::Open(AccessMode::Read)),
        "leases/peer.json"
    ));
    assert!(!wakes(close(AccessMode::Read), "leases/peer.json"));
    for kind in [modify, create, rename] {
        assert!(!wakes(kind, "leases/own.run"));
    }
    assert!(wakes(close(AccessMode::Write), "leases/peer.json"));
    assert!(wakes(modify, "leases/peer.json"));
    assert!(wakes(remove, "tickets/peer.json"));
    assert!(wakes(remove, "leases/peer.json"));
    for kind in [create, rename, modify] {
        assert!(wakes(kind, "leases/peer.run"), "{kind:?}");
    }
}
