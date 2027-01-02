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

#[test]
fn split_suite_leaves_one_slot_free_while_rust_compiles_or_starts() {
    let mut table = table(16 * EACH, 8);
    assert!(starts(&mut table, "pytest", split(1, 7)));
    granted(&mut table, "rust", Ask::Starts { place: 2 });
    assert_eq!(goes_on(&mut table, "pytest", 8), 7, "silent Rust keeps one");
    assert!(
        !starts(&mut table, "serial", split(3, 1)),
        "serial suite cannot steal it"
    );
    let compile = Long::Build {
        width: 8,
        slots: 0,
        each: EACH,
        beside: EACH,
        yields: false,
        grows: Grows::Perhaps,
    };
    assert!(starts(&mut table, "rust", long(2, compile)));
    assert_eq!(
        goes_on(&mut table, "pytest", 8),
        7,
        "compiling Rust keeps one"
    );
    assert!(!starts(&mut table, "serial", split(3, 1)));
    granted(&mut table, "rust", Ask::LongEnded);
    assert!(
        starts(&mut table, "serial", split(3, 1)),
        "free once Rust ended"
    );
}

#[test]
fn compiler_jobs_in_flight_hold_their_memory_until_their_tokens_return() {
    let mut run = table(8 * JOB, 6);
    assert!(starts(&mut run, "compiler", suite(1, 6, 6 * JOB)));
    assert!(starts(&mut run, "", Ask::Width { slots: Some(2) }));
    let four_still_busy = |paid| {
        assert_eq!(paid, 2);
        4
    };
    assert_eq!(
        run.compiler_row("compiler", JOB, 2, four_still_busy),
        Some(4)
    );
    assert_eq!(run.in_use(), 4);
    assert_eq!(run.held(true).bytes, 4 * JOB);
    assert_eq!(run.compiler_row("compiler", JOB, 2, |paid| paid), Some(2));
    assert_eq!(run.in_use(), 2);
    assert_eq!(run.held(true).bytes, 2 * JOB);
}
