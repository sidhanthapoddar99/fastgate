//! A build that runs gets wider and narrower with its run.

use super::*;

/// The run has `slots` threads and `memory` from now on.
fn becomes(table: &mut Table, slots: u32, memory: u64) {
    *table = table.raised(gate(memory));
    granted(table, "run", Ask::Width { slots: Some(slots) });
}

fn in_use(table: &mut Table) -> u32 {
    let room = granted(table, "run", Ask::Width { slots: None });
    room.expect("an answer").slots
}

/// The most jobs of the build of `member`, which ends.
fn most(table: &mut Table, member: &str) -> u32 {
    let room = granted(table, member, Ask::LongEnded);
    room.expect("an answer").jobs
}

/// It holds what a build that starts then would get: a job for each thread, within what it asked for
/// and the memory, with room for one case.
#[test]
fn a_build_that_runs_gets_what_one_that_starts_would_get() {
    for (asks, slots, memory, gets) in [
        (16, 8, 64 * JOB, 8),
        (3, 8, 64 * JOB, 3),
        (16, 8, 4 * JOB + CASE, 4),
        (16, 1, 64 * JOB, 1),
    ] {
        let mut run = table(JOB, 1);
        assert_eq!(jobs(&mut run, "a", build(0, asks)), Some(1));
        becomes(&mut run, slots, memory);
        assert_eq!(run.jobs(), Some(gets), "{asks} {slots}");
        assert_eq!(in_use(&mut run), gets);
        assert_eq!(run.held(true).bytes, u64::from(gets) * JOB);
        run.told();
        assert_eq!(most(&mut run, "a"), gets);
        let mut late = table(memory, slots);
        assert_eq!(jobs(&mut late, "a", build(0, asks)), Some(gets));
    }
}

/// What runs keeps its memory, and a case that waits for a free thread goes before the build. The
/// build takes the rest, and what a case leaves when no other waits.
#[test]
fn cases_go_before_a_build_that_grows() {
    let mut run = table(JOB + CASE, 2);
    assert_eq!(jobs(&mut run, "a", build(0, 8)), Some(1));
    assert!(starts(&mut run, "b", case(1)));
    assert!(!starts(&mut run, "b", case(1)), "no memory is left");
    run = run.raised(gate(2 * JOB + CASE));
    assert_eq!(run.jobs(), Some(1), "the case that waits comes first");
    assert!(starts(&mut run, "b", case(1)));
    assert_eq!(run.jobs(), Some(1));
    granted(&mut run, "b", CASE_ENDED);
    assert_eq!(run.jobs(), Some(2), "nothing else waits for it");
    granted(&mut run, "b", CASE_ENDED);
    assert_eq!(run.jobs(), Some(2), "it leaves the room of one case");
    assert!(starts(&mut run, "b", case(1)));
}

/// In a plain run a case counts for at most its thread's part of the memory. When that gets larger
/// while a build runs, the build leaves room for the larger case.
#[test]
fn a_build_that_grows_leaves_room_for_a_case_as_it_counts_by_then() {
    let mut run = Table::new(plain_run(JOB, 2), 2);
    assert_eq!(jobs(&mut run, "a", build(0, 8)), Some(1));
    let more = plain_run(7168 * MIB, 4);
    run = run.raised(more);
    granted(&mut run, "run", Ask::Width { slots: Some(4) });
    let mut late = Table::new(more, 4);
    assert_eq!(jobs(&mut late, "a", build(0, 8)), Some(2));
    assert_eq!(run.jobs(), Some(2));
    assert!(starts(&mut run, "b", case(1)), "{run:?}");
}

/// Nothing tells its compilers of other jobs, so what the run gets later goes to others.
#[test]
fn a_build_that_keeps_its_jobs_leaves_the_rest_to_others() {
    let mut run = table(JOB + CASE, 1);
    assert_eq!(jobs(&mut run, "a", build(0, 8)), Some(1));
    becomes(&mut run, 2, 2 * JOB + CASE);
    let room = granted(&mut run, "a", Ask::Keeps).expect("its room");
    assert_eq!((room.jobs, room.bytes), (2, 2 * JOB), "it had not started");
    becomes(&mut run, 8, 64 * JOB);
    assert_eq!((run.jobs(), run.over(), in_use(&mut run)), (None, 0, 2));
    assert_eq!(run.held(true).bytes, 2 * JOB);
    assert!(run.next("b", Ask::Keeps).is_err(), "it has no build");
    assert_eq!(most(&mut run, "a"), 2);
}

/// The process that gave the build more jobs died before it told of them. The run then gives their
/// threads away, so a build that starts afterwards does not have them.
#[test]
fn a_build_starts_without_the_jobs_that_nobody_told_it_of() {
    let mut run = table(JOB + CASE, 1);
    assert_eq!(jobs(&mut run, "a", build(0, 12)), Some(1));
    becomes(&mut run, 12, 64 * JOB);
    run.tells(11);
    granted(&mut run, "run", Ask::Width { slots: Some(2) });
    assert_eq!((run.jobs(), in_use(&mut run)), (Some(12), 1));
    let room = granted(&mut run, "a", Ask::Keeps).expect("its room");
    assert_eq!((room.jobs, room.bytes), (1, JOB));
    assert_eq!((in_use(&mut run), run.held(true).bytes), (1, JOB));
    assert_eq!(most(&mut run, "a"), 1);
}

/// The cases that hold every thread wait for one, so no memory is kept for them.
#[test]
fn a_build_grows_beside_cases_that_wait_for_a_thread() {
    let mut run = table(JOB + 2 * CASE, 2);
    assert_eq!(jobs(&mut run, "a", build(0, 2)), Some(1));
    assert!(starts(&mut run, "b", case(1)) && starts(&mut run, "b", case(1)));
    assert!(!starts(&mut run, "b", case(1)), "no thread is left");
    run = run.raised(gate(2 * JOB + 2 * CASE));
    assert_eq!(run.jobs(), Some(2));
}

/// The same in every order, also when the run gets narrower again.
#[test]
fn no_order_of_a_growing_build_and_larger_cases_leaves_a_case_without_room() {
    let actors = [
        ("a", build(0, 8)),
        ("b", case(1)),
        ("b", case(1)),
        ("c", build(2, 2)),
    ];
    for memory in [6144, 7168, 9216] {
        let start = World::new(Table::new(plain_run(JOB, 2), 2), &actors, Looks::Nothing);
        let more = plain_run(memory * MIB, 4);
        walk_from(start.growing((4, more)), &actors);
    }
}

/// Cases can sleep for minutes, so a build does not wait until they end. It starts with the jobs that
/// fit beside them, and all that comes free is for its other jobs before anything new starts.
#[test]
fn a_build_starts_beside_the_cases_and_gets_its_other_jobs_first() {
    let mut run = table(4 * JOB + CASE, 8);
    for _ in 0..3 {
        assert!(starts(&mut run, "b", case(0)));
    }
    assert!(
        !starts(&mut run.clone(), "a", build(1, 8)),
        "it cannot grow"
    );
    assert_eq!(jobs(&mut run, "a", soon(1, 8)), Some(2));
    for gets in [3, 4] {
        assert!(!starts(&mut run, "s", small(2)) && !starts(&mut run, "b", case(0)));
        granted(&mut run, "s", Ask::LongEnded);
        granted(&mut run, "b", CASE_ENDED);
        assert_eq!(run.jobs(), Some(gets));
    }
    granted(&mut run, "b", CASE_ENDED);
    assert_eq!(run.jobs(), Some(4), "as many as after a wait");
    assert!(starts(&mut run, "b", case(0)));
}

/// What a build lacks waits for no loan, and a run that got narrower needs less.
#[test]
fn what_a_build_lacks_is_no_more_than_the_run_can_use() {
    let mut run = table(4 * JOB + CASE, 8);
    for _ in 0..3 {
        assert!(starts(&mut run, "b", case(0)));
    }
    assert_eq!(jobs(&mut run, "a", soon(1, 8)), Some(2));
    assert!(!starts(&mut run, "b", case(0)));
    let look = granted(&mut run, "run", IDLE).expect("an answer");
    assert_eq!(look.bytes, 0, "no case could use a loan");
    granted(&mut run, "run", Ask::Width { slots: Some(2) });
    assert_eq!((run.lacks_jobs(), run.jobs()), (0, Some(2)));
}

/// A build that starts beside cases, in every order of its jobs, new cases and a suite.
#[test]
fn no_order_of_a_build_that_starts_beside_cases_breaks_a_rule() {
    holds(&[
        ("a", soon(1, 4)),
        ("b", case(0)),
        ("b", case(0)),
        ("s", small(2)),
    ]);
    holds(&[
        ("a", soon(0, 2)),
        ("b", case(1)),
        ("c", case(2)),
        ("c", soon(2, 4)),
    ]);
    let actors = [("a", soon(0, 4)), ("b", case(1)), ("b", case(1))];
    let run = Table::new(gate(2 * JOB + CASE), 2);
    let worlds = walk(run, &actors, Looks::Lend);
    let lacks = |world: &World| world.table.lacks_jobs() > 0;
    assert!(worlds.iter().any(lacks), "some build starts narrow");
}

/// Long work that waits for the cases to end keeps the room that comes free.
#[test]
fn a_build_takes_nothing_that_a_suite_in_line_keeps() {
    let mut run = table(2 * JOB + CASE, 2);
    assert!(starts(&mut run, "b", case(1)));
    granted(&mut run, "run", Ask::Width { slots: Some(1) });
    granted(&mut run, "b", CASE_ENDED);
    assert_eq!(jobs(&mut run, "a", build(0, 8)), Some(1));
    assert!(starts(&mut run, "b", case(1)));
    assert!(
        !starts(&mut run, "s", suite(2, 1, JOB)),
        "the case has the thread"
    );
    granted(&mut run, "run", Ask::Width { slots: Some(2) });
    assert_eq!(run.jobs(), Some(1));
    assert!(starts(&mut run, "s", suite(2, 1, JOB)));
}

/// Each job stays charged until the build gave it back, and the last one never goes.
#[test]
fn a_build_of_a_narrower_run_keeps_what_its_compilers_use() {
    let mut run = table(64 * JOB, 8);
    assert_eq!(jobs(&mut run, "a", build(0, 8)), Some(8));
    granted(&mut run, "run", Ask::Width { slots: Some(1) });
    assert_eq!((run.jobs(), run.over(), in_use(&mut run)), (Some(8), 7, 8));
    run.resize(3);
    assert_eq!((run.over(), run.held(true).bytes), (2, 3 * JOB));
    granted(&mut run, "run", Ask::Width { slots: Some(4) });
    assert_eq!(
        (run.jobs(), run.over()),
        (Some(4), 0),
        "it may have one more"
    );
    assert_eq!(most(&mut run, "a"), 8);
}

/// A call that runs doctests told them their width, and a build without a pipe cannot be told of
/// more.
#[test]
fn a_build_whose_jobs_are_fixed_keeps_them() {
    for fixed in [false, true] {
        let mut run = table(64 * JOB, 1);
        let ask = doctests(0, 8, if fixed { 0 } else { 8 });
        assert_eq!(jobs(&mut run, "a", ask), Some(1));
        if fixed {
            run.fixed();
        }
        becomes(&mut run, 8, 64 * JOB);
        assert_eq!((run.jobs(), in_use(&mut run)), (None, 1));
        assert_eq!(most(&mut run, "a"), 1);
    }
}

/// The run gets wider while cases, some on borrowed memory, run beside the build, in every order. The
/// walk checks the memory in each state, so all of them together never pass what the run has.
#[test]
fn no_order_of_a_growing_build_and_cases_on_a_loan_passes_the_memory() {
    let actors = [("a", build(0, 4)), ("b", case(1)), ("b", case(1))];
    // From one thread to three, and from two busy ones to memory for a job more or two cases, not both.
    for ((slots, memory), more) in [
        ((1, JOB + CASE), (3, gate(3 * JOB + CASE))),
        ((2, JOB + 2 * CASE), (3, gate(2 * JOB + CASE))),
    ] {
        let start = World::new(Table::new(gate(memory), slots), &actors, Looks::Lend);
        let worlds = walk_from(start.growing(more), &actors);
        let grown = |world: &World| world.table.jobs() > Some(1);
        assert!(worlds.iter().any(grown), "{slots}");
        let borrows = |world: &World| world.used().bytes > world.table.allowance.memory;
        assert!(
            worlds.iter().any(borrows),
            "{slots}: some case runs on a loan"
        );
    }
}
