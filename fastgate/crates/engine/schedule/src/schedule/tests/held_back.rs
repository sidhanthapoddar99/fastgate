//! What a live run may ever get, and what keeps it from more threads now.

use super::*;
use crate::model::{Growth, Start};
use fastgate_base::allowance::HeldBack;

/// A run that can use any number of threads and has this many.
fn wide(run: &str, threads: u32) -> Live {
    live(ticket(run, "p", Class::Suite, (1, u32::MAX), 4, 0), threads)
}

/// The same with 2 GiB for each of its threads, which is all its memory can carry.
fn funded(run: &str, threads: u32) -> Live {
    let mut live = wide(run, threads);
    live.lease.grant.memory = u64::from(threads) * 2 * GIB;
    live.lease.ticket.ask.grow = Some(Growth {
        per_thread: 2 * GIB,
        most: 32 * GIB,
        ..Default::default()
    });
    live
}

/// What the first of `leases` may still get.
fn of(machine: &Machine, leases: &[Live]) -> (u32, Option<HeldBack>) {
    let it = reach(machine, leases, &leases[0], false);
    (it.most, it.held_back_by)
}

#[test]
fn a_run_with_all_there_is_has_no_reason_and_one_that_asked_for_less_has_its_tests() {
    let m = machine();
    assert_eq!(of(&m, &[wide("a", 24)]), (24, None));
    let asked = live(suite("a", "p", 0), 8);
    assert_eq!(of(&m, &[asked]), (8, Some(HeldBack::OwnTests)));
    // It borrows the reserve while it is alone.
    assert_eq!(of(&m, &[wide("a", 30)]), (30, None));
}

#[test]
fn the_runs_that_have_the_rest_hold_a_run_back() {
    let m = machine();
    let others = [wide("a", 10), wide("b", 14)];
    assert_eq!(of(&m, &others), (24, Some(HeldBack::OtherRuns)));
    // Four threads are free, and nothing says why it does not have them.
    let some = [wide("a", 10), wide("b", 10)];
    assert_eq!(of(&m, &some), (24, None));
}

#[test]
fn a_run_whose_memory_carries_no_more_threads_is_held_back_by_memory() {
    let m = machine();
    let mut own = funded("a", 4);
    let memory = Some(HeldBack::Memory);
    assert_eq!(of(&m, std::slice::from_ref(&own)), (24, memory));
    // Its memory may grow, and there is enough, so it gets more in a moment.
    own.slice = Some("/slice/a".into());
    let growth = own.lease.ticket.ask.grow.as_mut().expect("grows");
    (growth.live, growth.most) = (Some(32 * GIB), 8 * GIB);
    assert_eq!(of(&m, std::slice::from_ref(&own)), (24, None));
    // Another run has the memory, and few of the threads.
    let mut other = wide("b", 2);
    other.lease.grant.memory = 96 * GIB;
    assert_eq!(of(&m, &[own, other]), (24, memory));
}

#[test]
fn too_little_free_memory_holds_back_and_programs_outside_fastgate_give_no_reason() {
    let low = Machine::fixed(32, 128 * GIB, GIB);
    assert_eq!(of(&low, &[wide("a", 4)]), (24, Some(HeldBack::Memory)));
    let mut busy = machine();
    busy.busy_threads = 32.0;
    assert_eq!(of(&busy, &[wide("a", 4)]), (24, None));
}

#[test]
fn threads_a_run_gave_back_went_to_another_run_or_had_no_use() {
    let m = machine();
    let mut own = wide("a", 12);
    own.remaining_threads = Some(4);
    let why = |leases: &[Live], gave_way| reach(&m, leases, &leases[0], gave_way).held_back_by;
    let alone = [own.clone()];
    assert_eq!(why(&alone, false), Some(HeldBack::OwnTests));
    assert_eq!(why(&alone, true), None, "the other run has gone");
    let beside = [own, wide("b", 20)];
    assert_eq!(why(&beside, true), Some(HeldBack::OtherRuns));
}

#[test]
fn what_set_the_width_at_the_start_still_holds_a_run_that_cannot_grow() {
    let m = machine();
    let started = |start, alone| {
        let mut own = wide("a", 4);
        own.lease.ticket.ask.alone = alone;
        own.lease.grant.start = Some(start);
        of(&m, &[own]).1
    };
    let memory = Start::Memory {
        threads: 4,
        runner: 8 * GIB,
        each: 2 * GIB,
    };
    assert_eq!(started(memory, true), Some(HeldBack::Memory));
    assert_eq!(started(memory, false), None, "it may grow since then");
    let tools = |threads| Start::Tools { threads };
    assert_eq!(started(tools(4), false), Some(HeldBack::OwnTests));
    assert_eq!(started(tools(3), false), None, "it has grown");
}

#[test]
fn a_claim_of_names_alone_has_no_threads_and_no_reason() {
    let mut claim = wide("a", 0);
    claim.lease.ticket.ask = Ask::none();
    assert_eq!(of(&machine(), &[claim]), (0, None));
}
