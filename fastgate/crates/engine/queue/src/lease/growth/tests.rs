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
