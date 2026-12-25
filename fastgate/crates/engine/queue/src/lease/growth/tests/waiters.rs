//! What a run that grows leaves to the runs that wait in the queue.

use super::*;
use crate::store::{LeaseFile, TicketFile};
use fastgate_schedule::schedule::{Reason, Verdict};

/// Only a waiter that needs room the run could take goes first. One that waits for a lock, or for
/// the full share of another project, gains nothing when the free threads stay idle.
#[test]
fn a_waiter_that_needs_no_shared_room_does_not_hold_growth_back() {
    type Change = fn(&mut Ticket);
    let share: Change = |ticket| ticket.cap.threads = Some(1);
    let lock: Change = |ticket| {
        let locks = &mut ticket.ask.locks;
        locks.insert("db".into(), model::LockMode::Exclusive);
    };
    let wide: Change = |ticket| ticket.ask.threads_min = 16;
    let cases = [
        ("other", lock, 6),
        ("other", share, 6),
        // The run's own threads count in this share, so it would take what the waiter waits for.
        ("p", share, 1),
        ("other", wide, 1),
    ];
    for (at, (project, change, expected)) in cases.into_iter().enumerate() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::at(temp.path()).unwrap();
        let (lease, q) = running(&store);
        let entry = |run: &str| {
            let mut ticket = Ticket::fixture(run, 8, GIB);
            ticket.ask.threads_min = 1;
            ticket.who.project = project.into();
            change(&mut ticket);
            ticket
        };
        let admission = store.admission().unwrap();
        let holder = model::Lease::fixture(entry("holder"), 1);
        let launch = LaunchRecord::for_ticket(&holder.ticket);
        let _holder = store
            .write_lease_with_launch(&admission, &holder, &launch)
            .unwrap();
        let _waiter = store.write_ticket(&admission, &entry("waiter")).unwrap();
        admission.release().unwrap();
        let events = lease.subscribe(q, 8, || {}).unwrap();
        assert_eq!(grow(&events, &lease, 1, 6), expected, "case {at}");
    }
}

/// A run that wants every thread of the machine and starts on one, and holds or waits for a lock.
fn wants_a_lock(run: &str, seq: u64) -> Ticket {
    let mut ticket = Ticket::fixture(run, 24, GIB);
    ticket.seq = seq;
    ticket.ask.threads_min = 1;
    ticket.who.project = "other".into();
    let locks = &mut ticket.ask.locks;
    locks.insert("db".into(), model::LockMode::Exclusive);
    ticket
}

/// The first of `runs` holds the lock on four threads, and the others wait for it.
fn at_one_lock(store: &Store, runs: &[&str]) -> (LeaseFile, Vec<TicketFile>) {
    let admission = store.admission().unwrap();
    let mut tickets = (100..).zip(runs).map(|(seq, run)| wants_a_lock(run, seq));
    let holder = model::Lease::fixture(tickets.next().unwrap(), 4);
    let launch = LaunchRecord::for_ticket(&holder.ticket);
    let holder = store
        .write_lease_with_launch(&admission, &holder, &launch)
        .unwrap();
    let waiting = tickets.map(|ticket| store.write_ticket(&admission, &ticket).unwrap());
    (holder, waiting.collect())
}

/// A run keeps the width it starts on, so one that waits for a lock must find its floor free when it
/// gets it: a quarter of the 24 threads it could hold. The runs behind it at that lock start only
/// after it, so they take nothing more from the run that grows.
#[test]
fn a_grown_run_leaves_the_next_run_at_a_lock_the_room_to_start() {
    for waiting in [&["holder", "next"][..], &["holder", "next", "b", "c", "d"]] {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::at(temp.path()).unwrap();
        let (lease, q) = running_beside(&store, 24, 24);
        let (holder, tickets) = at_one_lock(&store, waiting);
        let events = lease.subscribe(q.clone(), 24, || {}).unwrap();
        assert_eq!(grow(&events, &lease, 1, 24), 14, "{waiting:?}");
        drop((holder, tickets));
        let mut next = Request::fixture("next", 24, GIB);
        next.ask = wants_a_lock("next", 0).ask;
        let next = q.admit(next, Wait::No, &mut |_| {}).unwrap();
        assert_eq!(next.threads(), 10);
        next.release().unwrap();
    }
}

/// A run that waits for the lock of this run starts only once this one has ended, and then it finds
/// the room of this one too. So this run leaves it nothing meanwhile.
#[test]
fn a_waiter_at_the_lock_of_this_run_keeps_nothing_free() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let locks = wants_a_lock("waiter", 100).ask.locks;
    let (lease, q) = running_with(&store, 24, 24, |ask| ask.locks = locks);
    let admission = store.admission().unwrap();
    let waiter = wants_a_lock("waiter", 100);
    let _waits = store.write_ticket(&admission, &waiter).unwrap();
    admission.release().unwrap();
    let events = lease.subscribe(q, 24, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 24), 24);
}

/// A long run that waits for more threads than are free now, first in the queue, gets every thread
/// that comes free: a run that grows takes none of them.
#[test]
fn a_run_that_waits_for_its_floor_keeps_what_is_free() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, q) = running_beside(&store, 24, 24);
    let mut peer = Ticket::fixture("peer", 21, GIB);
    peer.ask.threads_min = 21;
    let peer = model::Lease::fixture(peer, 21);
    let launch = LaunchRecord::for_ticket(&peer.ticket);
    let mut waiter = Ticket::fixture("waiter", 24, GIB);
    waiter.ask.threads_min = 1;
    waiter.registered_tick = crate::clock::boot_ms();
    let admission = store.admission().unwrap();
    let _peer = store
        .write_lease_with_launch(&admission, &peer, &launch)
        .unwrap();
    let waits = store.write_ticket(&admission, &waiter).unwrap();
    admission.release().unwrap();
    let events = lease.subscribe(q.clone(), 24, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 24), 1);
    let (scan, machine) = (store.scan().unwrap(), q.machine().unwrap());
    let plan = crate::admit::plan(&q.limits, &machine, &scan, vec![waiter.clone()]).unwrap();
    let waits_for_six = |verdict: &Verdict| {
        let Verdict::Waits { reason, .. } = verdict else {
            return false;
        };
        matches!(
            reason,
            Reason::Narrow {
                need: 6,
                free: 2,
                ..
            }
        )
    };
    assert!(
        plan.verdict(&waiter.run).is_some_and(waits_for_six),
        "{plan:?}"
    );
    drop(waits);
    assert_eq!(grow(&events, &lease, 1, 24), 3);
}
