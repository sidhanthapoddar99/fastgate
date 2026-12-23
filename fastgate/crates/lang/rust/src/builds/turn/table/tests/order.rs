//! Who goes first, and what keeps whom waiting.

use super::*;

const GIB: u64 = 1 << 30;

#[test]
fn the_first_target_in_line_builds_next() {
    let mut table = table(16 * GIB, 8);
    assert_eq!(jobs(&mut table, "a", build(5, 8)), Some(7));
    assert_eq!(jobs(&mut table, "c", build(2, 8)), None);
    assert_eq!(jobs(&mut table, "b", build(1, 8)), None);
    granted(&mut table, "a", Ask::LongEnded);
    assert_eq!(jobs(&mut table, "c", build(2, 8)), None, "b goes first");
    assert_eq!(jobs(&mut table, "b", build(1, 8)), Some(7));
}

/// A free turn stays free for a target that started earlier and has not asked yet, until that one
/// asks for anything or ends, or the build has waited long enough. A later target holds up no one.
#[test]
fn a_build_gives_way_to_an_earlier_target_that_is_still_silent() {
    let started = || {
        let mut table = table(16 * GIB, 8);
        for (member, place) in [("long", 0), ("short", 1), ("last", 2)] {
            granted(&mut table, member, Ask::Starts { place });
        }
        assert_eq!(jobs(&mut table, "short", yielding(1, 8)), None);
        table
    };
    let mut table = started();
    assert_eq!(jobs(&mut table, "long", yielding(0, 8)), Some(7));
    assert_eq!(jobs(&mut table, "short", yielding(1, 8)), None);
    granted(&mut table, "long", Ask::LongEnded);
    assert_eq!(jobs(&mut table, "short", yielding(1, 8)), Some(7));
    for speaks in [case(0), Ask::Quiet, Ask::Gone] {
        let mut table = started();
        granted(&mut table, "long", speaks);
        assert!(starts(&mut table, "short", yielding(1, 8)), "{speaks:?}");
    }
    let mut table = started();
    assert_eq!(jobs(&mut table, "short", build(1, 8)), Some(7));
    granted(&mut table, "short", Ask::LongEnded);
    let next = jobs(&mut table, "last", yielding(2, 8));
    assert_eq!(next, Some(7), "one build waited for it, and no other does");
}

/// A build that gives way keeps no room, so the cases go on. A later build that has waited long
/// enough does not pass it.
#[test]
fn a_build_that_gives_way_holds_back_later_builds_and_no_case() {
    let mut table = table(4 * GIB, 8);
    granted(&mut table, "long", Ask::Starts { place: 0 });
    assert!(!starts(&mut table, "short", yielding(1, 8)));
    assert!(!starts(&mut table, "last", build(2, 8)), "short is first");
    assert!(starts(&mut table, "c", case(3)));
    assert!(starts(&mut table, "c", case(3)));
    assert!(!starts(&mut table, "short", build(1, 8)), "3 GiB are held");
    assert!(!starts(&mut table, "c", case(3)), "now it keeps the room");
    granted(&mut table, "c", CASE_ENDED);
    assert!(starts(&mut table, "short", build(1, 8)));
}

/// A build leaves room for one case of another target, and always has one job.
#[test]
fn a_build_leaves_room_for_one_case() {
    for (memory, width, expected) in [
        (16 * GIB, 8, 7),
        (8 * GIB, 4, 3),
        (4 * GIB, 2, 1),
        (JOB, 1, 1),
    ] {
        let mut table = table(memory, 8);
        assert_eq!(jobs(&mut table, "a", build(0, width)), Some(expected));
    }
    let mut table = table(16 * GIB, 8);
    assert!(starts(&mut table, "a", build(0, 8)));
    assert!(starts(&mut table, "b", case(1)), "beside the build");
}

#[test]
fn a_build_waits_for_the_cases_and_lets_no_new_one_start() {
    let mut table = table(9 * GIB, 8);
    for _ in 0..3 {
        assert!(starts(&mut table, "b", case(1)));
    }
    assert!(!starts(&mut table, "a", build(2, 8)), "4.5 GiB are held");
    assert!(!starts(&mut table, "b", case(1)), "the build is next");
    granted(&mut table, "b", CASE_ENDED);
    let started = jobs(&mut table, "a", build(2, 8));
    assert_eq!(started, Some(3), "9 GiB hold three beside two cases");
    assert!(!starts(&mut table, "b", case(1)), "nothing is left");
}

/// The build waits for a suite, not for the cases, so what is left is theirs meanwhile.
#[test]
fn cases_go_on_while_suites_leave_no_room_for_a_build() {
    let mut table = table(8 * GIB, 8);
    assert!(starts(&mut table, "s", suite(1, 2, 6656 * MIB)));
    assert!(!starts(&mut table, "a", build(0, 8)));
    assert!(starts(&mut table, "b", case(2)));
    granted(&mut table, "s", Ask::Gone);
    assert!(!starts(&mut table, "b", case(2)), "now the build is next");
}

/// A stream of short cases does not hold back a wide suite: once the cases that run have ended, it
/// starts, and no new one started meanwhile.
#[test]
fn a_wide_suite_starts_once_the_running_cases_end() {
    let mut table = table(64 * GIB, 8);
    for _ in 0..8 {
        assert!(starts(&mut table, "a", case(0)));
    }
    assert!(!starts(&mut table, "a", case(0)), "no slot is free");
    assert!(!starts(&mut table, "s", suite(1, 7, GIB)));
    for _ in 0..7 {
        assert!(!starts(&mut table, "s", suite(1, 7, GIB)));
        granted(&mut table, "a", CASE_ENDED);
        assert!(!starts(&mut table, "a", case(0)), "the suite is next");
    }
    assert!(starts(&mut table, "s", suite(1, 7, GIB)));
    assert!(!starts(&mut table, "a", case(0)), "all 8 slots are used");
}

/// While something longer than a case holds the slots a suite needs, the others are the cases'.
#[test]
fn cases_use_the_free_slots_until_long_work_ends() {
    for holder in [suite(0, 2, GIB), build(0, 8)] {
        // The suite waits for slots beside the other suite, and for memory beside the build.
        let mut table = table(64 * GIB, 8);
        assert!(starts(&mut table, "long", holder));
        assert!(!starts(&mut table, "wide", suite(1, 7, 50 * GIB)));
        assert!(starts(&mut table, "a", case(2)), "{holder:?}");
        granted(&mut table, "long", Ask::LongEnded);
        assert!(!starts(&mut table, "a", case(2)), "the suite is next");
        granted(&mut table, "a", CASE_ENDED);
        assert!(starts(&mut table, "wide", suite(1, 7, 50 * GIB)));
    }
}

/// A suite and a build that both wait for the cases never keep room from each other: the first in
/// line starts, then the other.
#[test]
fn a_waiting_suite_and_a_waiting_build_do_not_block_each_other() {
    for (first, second) in [
        (suite(0, 8, 9 * GIB), build(1, 8)),
        (build(0, 8), suite(1, 8, 9 * GIB)),
    ] {
        let mut table = table(10 * GIB, 8);
        for _ in 0..2 {
            assert!(starts(&mut table, "c", case(2)));
        }
        assert!(!starts(&mut table, "y", second));
        assert!(!starts(&mut table, "x", first));
        for _ in 0..2 {
            granted(&mut table, "c", CASE_ENDED);
        }
        assert!(!starts(&mut table, "y", second), "the first keeps the room");
        assert!(starts(&mut table, "x", first));
        assert!(!starts(&mut table, "y", second));
        granted(&mut table, "x", Ask::LongEnded);
        assert!(starts(&mut table, "y", second));
    }
}

/// A suite that can start smaller takes what the running cases leave free, with the memory of so many
/// processes and their controller. Below its least it waits, and the room that comes free is its own.
#[test]
fn a_range_takes_what_is_free_down_to_its_least() {
    let pool = range(1, (3, 6), GIB);
    for (memory, cases, got) in [
        (64, 0, Some(6)),
        (64, 2, Some(6)),
        (64, 3, Some(5)),
        (64, 5, Some(3)),
        (64, 6, None),
        (8, 2, Some(4)),
        (6, 2, None),
    ] {
        let mut table = table(memory * GIB, 8);
        for _ in 0..cases {
            assert!(starts(&mut table, "a", case(0)));
        }
        let room = granted(&mut table, "s", pool).map(|room| (room.slots, room.bytes));
        let whole = got.map(|slots: u32| (slots, u64::from(slots + 1) * GIB));
        assert_eq!(room, whole, "{memory} GiB, {cases} cases");
        if got.is_none() {
            assert!(!starts(&mut table, "a", case(0)), "the pool is next");
            granted(&mut table, "a", CASE_ENDED);
            assert_eq!(granted(&mut table, "s", pool).map(|r| r.slots), Some(3));
        }
    }
}

/// A later suite does not take what an earlier one waits for, unless the run's order lets it pass.
#[test]
fn a_suite_passes_an_earlier_one_only_when_the_order_lets_it() {
    let mut table = table(64 * GIB, 8);
    assert!(starts(&mut table, "long", suite(0, 4, GIB)));
    assert!(!starts(&mut table, "wide", suite(1, 8, GIB)));
    let small = |passes| Ask::Long {
        place: 2,
        work: Long::Suite {
            slots: 2,
            least: 2,
            processes: 1,
            each: GIB,
        },
        passes,
    };
    assert!(!starts(&mut table, "small", small(false)));
    assert!(starts(&mut table, "small", small(true)));
}

/// A suite that an earlier one keeps from starting holds back no case and no build, although its own
/// room is free, because nothing it waits for ends with the cases.
#[test]
fn a_suite_that_may_not_start_keeps_no_room() {
    let mut table = table(8 * GIB, 8);
    assert!(starts(&mut table, "long", suite(0, 2, 4 * GIB)));
    assert!(!starts(&mut table, "wide", suite(1, 3, 6 * GIB)));
    assert!(!starts(&mut table, "small", suite(2, 1, 2 * GIB)));
    assert!(starts(&mut table, "c", case(4)));
    assert!(starts(&mut table, "b", build(3, 1)));
    for ends in ["b", "long"] {
        granted(&mut table, ends, Ask::LongEnded);
    }
    assert!(!starts(&mut table, "c", case(4)), "now wide keeps the room");
    granted(&mut table, "c", CASE_ENDED);
    assert!(starts(&mut table, "wide", suite(1, 3, 6 * GIB)));
}

/// A doctest call beside its target's last case waits for memory that only this case gives back. So a
/// case of another target takes the free slot meanwhile.
#[test]
fn a_launch_that_does_not_fit_now_holds_back_nobody() {
    let mut table = table(2 * CASE, 2);
    assert!(starts(&mut table, "a", case(0)));
    let doctests = Ask::Case {
        next: ANY,
        place: 0,
        each: JOB,
        job: Some(JOB),
    };
    assert!(!starts(&mut table, "a", doctests));
    let timed = next_case(1, false, Takes::Millis(1));
    assert!(starts(&mut table, "b", timed));
}

/// Doctests that run alone take the turn, and a slot and a compiler's memory for each one, at once.
#[test]
fn a_doctest_call_takes_its_slots_with_the_turn() {
    let docs = doctests(0, 8, 8);
    let mut table = table(64 * GIB, 6);
    assert!(starts(&mut table, "b", build(1, 4)));
    assert!(!starts(&mut table, "a", docs), "another build has the turn");
    assert!(
        starts(&mut table, "c", case(2)),
        "only a build is in its way"
    );
    granted(&mut table, "b", Ask::LongEnded);
    let room = granted(&mut table, "a", docs).expect("the case leaves five slots");
    assert_eq!((room.slots, room.jobs, room.bytes), (5, 5, 5 * JOB));
    assert!(!starts(&mut table, "c", case(2)), "all slots are used");
}

/// Between Rust targets a free slot goes to the first in line, as long as it can use it.
#[test]
fn a_free_slot_goes_to_the_first_target_that_waits() {
    let mut table = table(64 * GIB, 2);
    assert!(starts(&mut table, "b", case(1)));
    assert!(starts(&mut table, "b", case(1)));
    assert!(!starts(&mut table, "a", case(0)));
    granted(&mut table, "b", CASE_ENDED);
    assert!(!starts(&mut table, "b", case(1)), "a waited first");
    assert!(starts(&mut table, "a", case(0)));
    granted(&mut table, "b", CASE_ENDED);
    assert!(starts(&mut table, "b", case(1)), "a waits no more");
}

/// A target that got a slot or has no case left holds nobody back.
#[test]
fn a_target_that_can_start_nothing_holds_nobody_back() {
    let mut empty = table(64 * GIB, 2);
    for _ in 0..2 {
        assert!(starts(&mut empty, "b", case(1)));
    }
    assert!(!starts(&mut empty, "a", case(0)));
    granted(&mut empty, "b", CASE_ENDED);
    granted(&mut empty, "a", Ask::NoCase { place: 0 });
    assert!(starts(&mut empty, "b", case(1)));
}

/// A launch too big for what a suite leaves waits for the suite, and smaller ones go on meanwhile.
#[test]
fn a_launch_that_only_a_suite_keeps_waiting_holds_back_no_smaller_one() {
    let doctest = Ask::Case {
        next: ANY,
        place: 0,
        each: JOB,
        job: None,
    };
    let mut table = table(8 * GIB, 8);
    assert!(starts(&mut table, "s", suite(3, 2, 8 * GIB - CASE)));
    assert!(!starts(&mut table, "a", doctest));
    assert!(starts(&mut table, "b", case(1)));
}

/// A narrower run says what is still in use and starts nothing until that fits.
#[test]
fn a_narrower_run_starts_no_case_until_what_runs_fits() {
    let to = |table: &mut Table, slots| {
        let room = granted(table, "run", Ask::Width { slots });
        room.expect("an answer").slots
    };
    let mut table = table(64 * GIB, 8);
    for _ in 0..3 {
        assert!(starts(&mut table, "a", case(0)));
    }
    assert_eq!(to(&mut table, Some(2)), 3, "three cases run");
    granted(&mut table, "a", CASE_ENDED);
    assert!(!starts(&mut table, "a", case(0)), "two run on two threads");
    granted(&mut table, "a", CASE_ENDED);
    assert_eq!(to(&mut table, None), 1);
    assert!(starts(&mut table, "a", case(0)));
    assert_eq!(to(&mut table, Some(8)), 2, "it grows at once");
    assert!(starts(&mut table, "a", case(0)));
}

/// A suite that asked for more than the run has now would wait for ever, so it gets what there is.
#[test]
fn a_suite_that_waits_in_a_run_that_shrinks_starts_on_fewer_slots() {
    let mut table = table(64 * GIB, 8);
    assert!(starts(&mut table, "h", suite(0, 4, GIB)));
    assert!(!starts(&mut table, "s", suite(1, 6, GIB)));
    granted(&mut table, "run", Ask::Width { slots: Some(2) });
    granted(&mut table, "h", Ask::LongEnded);
    let room = granted(&mut table, "s", suite(1, 6, GIB)).expect("it starts");
    assert_eq!(room.slots, 2);
}

/// A plain run has memory for each thread, however little that is.
#[test]
fn a_plain_run_charges_a_case_its_threads_part_at_most() {
    let plain = Allowance {
        memory: 4 * GIB,
        most: Some(512 * MIB),
    };
    assert_eq!((plain.width(8, CASE), gate(4 * GIB).width(8, CASE)), (8, 2));
    let mut table = Table::new(plain, 8);
    for _ in 0..8 {
        let room = granted(&mut table, "a", case(0)).expect("a slot");
        assert_eq!((room.slots, room.bytes), (1, 512 * MIB));
    }
    assert!(!starts(&mut table, "a", case(0)));
}

#[test]
fn too_little_memory_and_memory_nobody_held_are_errors() {
    let tight = table(CASE - 1, 8);
    let why = |ask| tight.next("a", ask).expect_err("refused");
    assert!(why(build(0, 1)).contains("cannot fund one compiler job"));
    assert!(why(case(0)).contains("cannot fund a launch"));
    assert!(why(CASE_ENDED).contains("nothing held"));
}

/// Each piece of long work waits at a place of its own, also while a build runs, and a build of no
/// width still builds with a job.
#[test]
fn a_place_belongs_to_one_piece_of_work_and_a_build_has_a_job() {
    let mut table = table(16 * GIB, 8);
    assert_eq!(jobs(&mut table, "a", build(0, 0)), Some(1));
    assert_eq!(jobs(&mut table, "b", build(1, 4)), None);
    let twice = table.next("c", build(1, 4)).expect_err("refused");
    assert!(twice.contains("wait at place 1"), "{twice}");
    let again = table.next("a", build(0, 4)).expect_err("refused");
    assert!(again.contains("an earlier build"), "{again}");
}

/// A doctest call gets the slot when its memory fits, else a case of the same target does. While
/// neither fits, the target stands in line for the case.
#[test]
fn a_compiler_job_goes_first_where_it_fits() {
    let either = Ask::Case {
        next: ANY,
        place: 0,
        each: CASE,
        job: Some(JOB),
    };
    let mut table = table(JOB + CASE, 8);
    let room = granted(&mut table, "a", either).expect("both fit");
    assert_eq!((room.bytes, room.jobs), (JOB, 1));
    let room = granted(&mut table, "a", either).expect("a case fits");
    assert_eq!((room.bytes, room.jobs), (CASE, 0));
    assert!(!starts(&mut table, "a", either));
    let again = table.next("a", either).expect("an answer").0;
    assert_eq!(again, table, "a second look changes nothing");
    granted(&mut table, "a", CASE_ENDED);
    let short = next_case(1, false, Takes::Millis(1));
    assert!(!starts(&mut table, "b", short), "the case of a is first");
    assert!(starts(&mut table, "a", either));
}

/// A call that runs doctests keeps the width it starts with and holds the run's one build turn, so it
/// waits for half of what the end of the cases could give it. Then it starts on what is free, and
/// the cases of the other targets go on.
#[test]
fn doctests_start_once_half_of_what_they_can_get_is_free() {
    let calls = |memory, running| {
        let mut table = table(memory, 8);
        for _ in 0..running {
            assert!(starts(&mut table, "a", case(0)));
        }
        let room = granted(&mut table, "d", doctests(1, 8, 8));
        room.map(|room| (room.jobs, room.slots))
    };
    assert_eq!(calls(64 * GIB, 0), Some((8, 8)));
    assert_eq!(calls(64 * GIB, 4), Some((4, 4)));
    assert_eq!(calls(64 * GIB, 5), None, "three of eight slots are free");
    assert_eq!(
        calls(10 * GIB, 2),
        Some((2, 2)),
        "7 GiB, less those of one case, of the four that 10 GiB hold"
    );
    assert_eq!(calls(10 * GIB, 4), None, "4 GiB hold one job beside a case");
    let mut table = table(64 * GIB, 8);
    for _ in 0..8 {
        assert!(starts(&mut table, "a", case(0)));
    }
    for _ in 0..4 {
        assert!(!starts(&mut table, "d", doctests(1, 8, 8)));
        assert!(!starts(&mut table, "a", case(0)), "the doctests are next");
        granted(&mut table, "a", CASE_ENDED);
    }
    assert_eq!(jobs(&mut table, "d", doctests(1, 8, 8)), Some(4));
    granted(&mut table, "a", CASE_ENDED);
    assert!(starts(&mut table, "a", case(0)), "cases go on beside it");
}

/// What a suite holds may stay in use for its whole length, so doctests do not wait for it: they
/// start on the little that is left of the run.
#[test]
fn doctests_wait_for_no_slot_and_no_memory_that_a_suite_holds() {
    let mut table = table(64 * GIB, 8);
    assert!(starts(&mut table, "s", suite(0, 5, GIB)));
    assert!(starts(&mut table, "a", case(2)));
    assert_eq!(jobs(&mut table, "d", doctests(1, 8, 8)), Some(2));
    granted(&mut table, "d", Ask::LongEnded);
    assert!(starts(&mut table, "t", suite(3, 1, 58 * GIB)));
    let left = jobs(&mut table, "d", doctests(1, 8, 8));
    assert_eq!(left, Some(1), "5 GiB, less those of two cases");
}

fn next_case(place: u32, failed: bool, takes: Takes) -> Ask<'static> {
    Ask::Case {
        place,
        next: Next::Case { failed, takes },
        each: CASE,
        job: None,
    }
}

/// The run has one order for the cases of all its targets, whatever the targets' own places are.
#[test]
fn a_free_slot_goes_to_the_case_that_comes_first_in_the_run() {
    let listing = |place| Ask::Case {
        place,
        next: Next::Listing,
        each: CASE,
        job: None,
    };
    // From the last to the first. The first target of the run asks for the last of them.
    let order = [
        next_case(0, false, Takes::Millis(20)),
        next_case(1, false, Takes::Millis(85_000)),
        next_case(2, false, Takes::Unknown),
        next_case(3, true, Takes::Millis(5)),
        listing(4),
    ];
    let names = ["short", "long", "untimed", "failed", "listing"];
    let mut table = table(64 * GIB, 1);
    assert!(starts(&mut table, "runs", case(9)));
    for (name, ask) in names.iter().zip(order) {
        assert!(!starts(&mut table, name, ask), "{name}: the slot is used");
    }
    let mut holder = "runs";
    for at in (0..order.len()).rev() {
        granted(&mut table, holder, CASE_ENDED);
        for behind in 0..at {
            assert!(!starts(&mut table, names[behind], order[behind]), "{at}");
        }
        holder = names[at];
        assert!(starts(&mut table, holder, order[at]), "{holder} is next");
    }
}

/// Without recorded times no target waits until another has started all its cases: the slots that
/// come free go to the target with the fewest, until both have as many.
#[test]
fn targets_without_recorded_times_share_the_slots() {
    let mut table = table(64 * GIB, 8);
    for _ in 0..8 {
        assert!(starts(&mut table, "many", case(0)));
    }
    let mut few = 0;
    for _ in 0..8 {
        assert!(!starts(&mut table, "few", case(1)), "all slots are used");
        granted(&mut table, "many", CASE_ENDED);
        if !starts(&mut table, "many", case(0)) {
            assert!(starts(&mut table, "few", case(1)));
            few += 1;
        }
    }
    assert_eq!(few, 4);
}
