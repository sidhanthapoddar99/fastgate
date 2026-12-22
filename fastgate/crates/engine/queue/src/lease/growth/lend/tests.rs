//! A machine of 16 threads, of which the reserve keeps 4.

use super::*;
use crate::store::{LeaseFile, Store, TicketFile};
use crate::{Probe, Queue};
use fastgate_base::amount::Amount;
use fastgate_schedule::model;
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn limits() -> model::Limits {
    model::Limits {
        reserve_cpu: Amount::Count(4),
        ..model::Limits::fixture(GIB / 4).lending(true)
    }
}

/// A run granted the 12 threads of the usual budget, with its watch on the queue.
struct Lone {
    store: Store,
    lease: Lease,
    events: CapacityEvents,
    _dir: tempfile::TempDir,
}

fn ticket(run: &str, threads: (u32, u32), seq: u64) -> Ticket {
    let mut ticket = Ticket::fixture(run, threads.1, GIB);
    ticket.ask.threads_min = threads.0;
    ticket.policy.kept.threads = 4;
    ticket.seq = seq;
    ticket
}

impl Lone {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let store = Store::at(dir.path()).expect("a store");
        let mut queue = Queue::new(store.clone(), limits());
        queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
        queue.cgroups.clear();
        let record = model::Lease::fixture(ticket("lone", (1, 64), 1), 12);
        let file = hold(&store, &record, Stage::Running);
        let lease = Lease::held(&queue, record, file, Duration::ZERO, GIB);
        let events = lease.subscribe(queue, 64, || {}).expect("a watch");
        Self {
            store,
            lease,
            events,
            _dir: dir,
        }
    }

    fn adjust(&self, width: u32, held: u32) -> u32 {
        let wanted = 64;
        let now = Use {
            width,
            held,
            wanted,
        };
        self.events.adjust(&self.lease, now).expect("adjusted")
    }

    fn charged(&self) -> u32 {
        let scan = self.store.scan().expect("a scan");
        assert!(scan.damaged.is_empty(), "every reader takes the record");
        let own = scan.registered(&self.lease.registration());
        own.expect("the run").charged_threads()
    }

    fn waits(&self, ticket: &Ticket) -> TicketFile {
        let admission = self.store.admission().expect("the lock");
        self.store.write_ticket(&admission, ticket).expect("waits")
    }

    fn runs(&self, ticket: Ticket, threads: u32) -> LeaseFile {
        hold(
            &self.store,
            &model::Lease::fixture(ticket, threads),
            Stage::Admitted,
        )
    }
}

/// A lease whose command has got to `stage`. One that never started ends with its lock.
fn hold(store: &Store, record: &model::Lease, stage: Stage) -> LeaseFile {
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = stage;
    let admission = store.admission().expect("the lock");
    let held = store.write_lease_with_launch(&admission, record, &launch);
    held.expect("a lease")
}

#[test]
fn a_lone_run_borrows_and_comes_down_as_its_targets_end() {
    let lone = Lone::new();
    assert_eq!(lone.adjust(12, 12), 16);
    assert_eq!(lone.charged(), 16);

    let second = ticket("second", (1, 64), 2);
    let waits = lone.waits(&second);
    assert_eq!(lone.adjust(16, 16), 6, "the width goes down at once");
    assert_eq!(lone.charged(), 16, "the ledger keeps what targets hold");
    assert_eq!(lone.adjust(6, 11), 6);
    assert_eq!(lone.charged(), 11, "one thread is free for the second run");

    drop(waits);
    let second = lone.runs(second, 1);
    assert_eq!(lone.adjust(6, 9), 6);
    assert_eq!(lone.charged(), 9);
    assert_eq!(lone.adjust(6, 6), 6);
    assert_eq!(lone.charged(), 6);

    second.release().expect("the second run ended");
    assert_eq!(lone.adjust(6, 6), 16, "alone again");
    assert_eq!(lone.charged(), 16);
}

#[test]
fn a_run_that_waits_for_something_else_gets_only_the_reserve_back() {
    let more_memory = |mut ticket: Ticket| {
        ticket.ask.memory = 80 * GIB;
        ticket
    };
    let alone = |mut ticket: Ticket| {
        ticket.ask.alone = true;
        ticket
    };
    for (why, waiter) in [
        ("memory", more_memory(ticket("second", (1, 64), 2))),
        ("the machine to itself", alone(ticket("second", (1, 64), 2))),
        ("more than its part", ticket("second", (8, 8), 2)),
    ] {
        let lone = Lone::new();
        assert_eq!(lone.adjust(12, 12), 16);
        let _waits = lone.waits(&waiter);
        assert_eq!(lone.adjust(16, 16), 12, "{why}");
    }
}

#[test]
fn a_run_that_never_borrowed_gives_nothing_of_its_grant() {
    let lone = Lone::new();
    let _waits = lone.waits(&ticket("second", (1, 64), 2));
    assert_eq!(lone.adjust(12, 12), 12);
    assert_eq!(lone.charged(), 12);
}

/// A second run that just started has not taken the rest of its part yet. Later, what is still
/// free is left over.
#[test]
fn threads_given_back_are_taken_again_only_once_the_other_run_had_its_time() {
    let lone = Lone::new();
    lone.adjust(12, 12);
    let second = ticket("second", (1, 64), 2);
    let mut young = model::Lease::fixture(second, 1);
    young.grant.at_ms = fastgate_base::time::now_ms();
    let held = hold(&lone.store, &young, Stage::Admitted);
    assert_eq!(lone.adjust(16, 16), 6);
    assert_eq!(lone.adjust(6, 6), 6, "it is down");
    assert_eq!(lone.adjust(6, 6), 6, "the other run is young");
    held.release().expect("released");
    let _old = lone.runs(ticket("older", (1, 64), 3), 1);
    assert_eq!(lone.adjust(6, 6), 11);
}

#[test]
fn a_gate_goes_back_to_its_grant_from_above_and_from_below() {
    let lone = Lone::new();
    lone.adjust(12, 12);
    lone.events.back_to_grant(&lone.lease).expect("back");
    assert_eq!(lone.charged(), 12);
    lone.adjust(12, 12);
    let _second = lone.runs(ticket("second", (1, 64), 2), 1);
    lone.adjust(16, 6);
    assert_eq!(lone.charged(), 6);
    lone.events.back_to_grant(&lone.lease).expect("back");
    assert_eq!(lone.charged(), 12);
}

#[test]
fn a_nested_run_and_a_claim_of_names_leave_the_run_alone() {
    let lone = Lone::new();
    let mut child = ticket("child", (1, 4), 2);
    child.parent = Some(lone.lease.registration());
    let _child = lone.waits(&child);
    let mut claim = ticket("claim", (0, 0), 3);
    claim.ask.memory = 0;
    let _claim = lone.runs(claim, 0);
    assert_eq!(lone.adjust(12, 12), 16);
}

#[test]
fn an_entry_nobody_can_read_changes_nothing() {
    let lone = Lone::new();
    let bad = lone.store.dir("leases").join("bad.json");
    std::fs::write(bad, "{").expect("a damaged entry");
    assert_eq!(lone.adjust(12, 12), 12);
}
