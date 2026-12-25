//! A suite that starts its processes one by one.

use super::*;

const EACH: u64 = 1024 * MIB;

/// A suite whose `slots` processes take [`EACH`].
fn split(place: u32, slots: u32) -> Ask<'static> {
    let suite = Long::Suite {
        slots,
        processes: slots,
        each: EACH,
    };
    long(place, suite)
}

/// The slots that `member` may use when it goes on with `slots` processes.
fn goes_on(table: &mut Table, member: &str, slots: u32) -> u32 {
    let ask = Ask::Processes { slots, each: EACH };
    granted(table, member, ask)
        .expect("it waits for nothing")
        .slots
}

#[test]
fn the_slot_and_the_memory_of_a_process_that_ended_go_to_other_work() {
    let mut table = table(4 * EACH, 4);
    assert!(starts(&mut table, "suite", split(1, 4)));
    assert!(!starts(&mut table, "other", split(2, 2)));
    assert_eq!(goes_on(&mut table, "suite", 3), 3);
    assert!(!starts(&mut table, "other", split(2, 2)), "one is too few");
    assert_eq!(goes_on(&mut table, "suite", 2), 2);
    assert!(starts(&mut table, "other", split(2, 2)));
    let held: Vec<_> = table.suites().collect();
    assert_eq!(held, [("other", 2), ("suite", 2)]);
}

#[test]
fn a_suite_keeps_one_slot_until_its_worker_ends() {
    let mut table = table(4 * EACH, 4);
    assert!(starts(&mut table, "suite", split(1, 4)));
    assert_eq!(goes_on(&mut table, "suite", 0), 1);
    assert_eq!(table.in_use(), 1);
    granted(&mut table, "suite", Ask::Gone);
    assert_eq!(table.in_use(), 0);
    let ask = Ask::Processes { slots: 1, each: 0 };
    assert!(table.next("suite", ask).is_err(), "it holds nothing");
}

#[test]
fn a_suite_gets_more_only_where_nothing_else_waits() {
    let mut table = table(4 * EACH, 4);
    assert!(starts(&mut table, "suite", split(1, 1)));
    assert!(starts(&mut table, "other", split(2, 3)));
    assert_eq!(goes_on(&mut table, "suite", 2), 1);
    assert!(table.wishes(), "the run keeps its threads for it");
    assert!(!starts(&mut table, "rust", case(3)));
    granted(&mut table, "other", Ask::Gone);
    assert_eq!(goes_on(&mut table, "suite", 2), 1, "a case waits");
    granted(&mut table, "rust", Ask::NoCase { place: 3 });
    assert_eq!(goes_on(&mut table, "suite", 2), 2);
    assert!(!table.wishes());
    assert_eq!(goes_on(&mut table, "suite", 9), 4, "all that the run has");
    granted(&mut table, "suite", Ask::Gone);
    assert!(!table.wishes(), "what is gone wants nothing");
}

#[test]
fn a_process_starts_only_with_its_memory() {
    let mut table = table(2 * EACH, 4);
    assert!(starts(&mut table, "suite", split(1, 1)));
    assert_eq!(goes_on(&mut table, "suite", 4), 2);
    assert_eq!(goes_on(&mut table, "suite", 1), 1);
    assert!(starts(&mut table, "other", split(2, 1)), "it is free again");
}
