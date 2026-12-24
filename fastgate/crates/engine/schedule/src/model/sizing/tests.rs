use crate::model::{Ask, Growth};

const GIB: u64 = 1 << 30;

#[test]
fn a_resource_ask_starts_at_one_thread_with_no_claims() {
    let ask = Ask::resources(8, GIB);
    assert_eq!((ask.threads_min, ask.threads_max, ask.memory), (1, 8, GIB));
    assert!(ask.slots.is_empty() && ask.locks.is_empty() && !ask.alone);
}

#[test]
fn leaves_share_the_room_one_per_thread() {
    let mut ask = Ask::resources(8, GIB);
    ask.fund_leaves(3, 2, u64::MAX);
    assert_eq!(ask.memory, 2 * GIB + (256 << 20));
    let mut ask = Ask::resources(8, GIB);
    ask.fund_leaves(0, 4, u64::MAX);
    assert_eq!(ask.memory, GIB + (256 << 20));
    let mut ask = Ask::resources(8, GIB);
    ask.fund_leaves(4, 4, 3 * GIB);
    assert_eq!(ask.memory, 3 * GIB);
}

/// Eight threads and 25 GiB: the whole room would never be free, so the run waits for one leaf.
#[test]
fn an_ask_that_may_grow_waits_for_one_leaf_and_grows_to_all() {
    let grown = |leaves| {
        let mut ask = Ask::resources(8, 4 * GIB);
        ask.grow = Some(Growth {
            per_thread: 2 * GIB,
            most: 25 * GIB,
            ..Default::default()
        });
        ask.fund_leaves(leaves, 8, 25 * GIB);
        (ask.memory, ask.grow.unwrap().per_thread)
    };
    assert_eq!(grown(2), (4 * GIB, 2 * GIB));
    assert_eq!(grown(17), (4 * GIB, 4 * GIB + (32 << 20)));
}

/// Only the width a lease may reach changes. A plan smaller than the measure stays, and without a
/// measure the plan holds.
#[test]
fn a_measured_run_may_borrow_on_the_memory_it_has() {
    let lease = |planned, measured| {
        let mut ticket = crate::model::Ticket::fixture("a", 16, 24 * GIB);
        ticket.ask.grow = Some(Growth {
            per_thread: planned,
            most: 48 * GIB,
            measured,
            ..Default::default()
        });
        ticket.ask.borrow_by_measure();
        crate::model::Lease::fixture(ticket, 6)
    };
    let width = |planned, measured| lease(planned, measured).width_limit(24 * GIB);
    assert_eq!(width(4 * GIB, 0), 6);
    assert_eq!(width(4 * GIB, 2 * GIB), 12);
    assert_eq!(width(4 * GIB, GIB / 2), 16, "never more than it asked for");
    assert_eq!(width(2 * GIB, 8 * GIB), 12);
    assert_eq!(lease(4 * GIB, GIB).ticket.ask.memory, 24 * GIB);
}
