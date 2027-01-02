//! Cases beyond the run's slots, while its cores are idle.

use super::*;

/// The run of `slots` threads with `cases` cases of `a` that hold them all and one of `b` that waits.
fn full(memory: u64, slots: u32) -> Table {
    let mut table = table(memory, slots);
    for _ in 0..slots {
        assert!(starts(&mut table, "a", case(1)));
    }
    assert!(!starts(&mut table, "b", case(2)), "every slot is held");
    table
}

/// A look that found so many hundredths of a core busy, on a machine whose runs share `usual`
/// threads.
fn look(table: &mut Table, (run, machine, usual): (u32, u32, u32)) {
    let busy = Some(Busy {
        run,
        machine,
        usual,
    });
    let until = Some(100);
    assert!(starts(table, "run", Ask::Look { busy, until }));
}

fn failed_before(place: u32) -> Ask<'static> {
    Ask::Case {
        ready: 1,
        place,
        next: Next::Case {
            failed: true,
            takes: Takes::Unknown,
        },
        each: CASE,
        job: None,
    }
}

fn in_use(table: &mut Table) -> u32 {
    let room = granted(table, "run", Ask::Width { slots: None });
    room.expect("an answer").slots
}

#[test]
fn a_run_is_short_of_threads_while_all_are_in_use_and_more_work_waits() {
    let mut cases = full(64 * CASE, 2);
    assert_eq!(cases.short_of_threads(false), Some(2));
    assert!(starts(&mut cases, "a", CASE_ENDED));
    assert_eq!(cases.short_of_threads(false), None, "one is free");
    assert!(starts(&mut cases, "b", case(2)));
    assert_eq!(cases.short_of_threads(false), None, "nothing waits");
    let ready = cases.short_of_threads(true);
    assert_eq!(ready, Some(2), "a check has not started");

    let mut suites = table(64 * CASE, 2);
    assert!(starts(&mut suites, "a", suite(1, 2, CASE)));
    assert_eq!(suites.short_of_threads(false), None);
    assert!(!starts(&mut suites, "b", suite(2, 1, CASE)));
    assert_eq!(suites.short_of_threads(false), Some(2));
    // A build needs no thread of its own.
    let mut builds = table(64 * CASE, 1);
    assert!(starts(&mut builds, "a", suite(1, 1, CASE)));
    let asks = [("b", 2), ("c", 3)];
    let started = asks.map(|(member, place)| starts(&mut builds, member, soon(place, 1)));
    assert!(!started[1], "one builds at a time");
    assert_eq!(builds.short_of_threads(false), None);
}

#[test]
fn one_more_case_starts_for_each_look_that_finds_a_core_idle() {
    let mut table = full(64 * CASE, 2);
    look(&mut table, (100, 100, 2));
    let room = granted(&mut table, "b", case(2)).expect("a core is idle");
    assert_eq!((room.slots, room.bytes), (1, CASE), "at its whole charge");
    assert!(!starts(&mut table, "b", case(2)), "one for each look");
    look(&mut table, (100, 100, 2));
    assert!(starts(&mut table, "b", case(2)));
    assert!(!starts(&mut table, "b", case(2)));
    look(&mut table, (101, 101, 2));
    assert!(!starts(&mut table, "b", case(2)), "no whole core is idle");
}

/// The run and the machine must both have left a core idle. Another run, or a server that the cases
/// use, can keep the machine busy while the run itself does nothing.
#[test]
fn no_case_goes_beyond_the_slots_when_one_reading_shows_no_idle_core() {
    for (busy, goes) in [
        ((0, 0, 2), true),
        ((150, 0, 2), false),
        ((0, 150, 2), false),
        ((0, 500, 6), true),
        ((0, 550, 6), false),
        // A run that borrowed threads has more than the machine's runs usually share.
        ((0, 100, 1), true),
    ] {
        let mut table = full(64 * CASE, 2);
        look(&mut table, busy);
        assert_eq!(starts(&mut table, "b", case(2)), goes, "{busy:?}");
    }
}

#[test]
fn a_look_that_is_too_old_counts_as_none() {
    for (now, goes) in [(100, true), (101, false)] {
        let mut table = full(64 * CASE, 2);
        look(&mut table, (0, 0, 2));
        table.expire(now);
        assert_eq!(starts(&mut table, "b", case(2)), goes, "{now}");
    }
}

#[test]
fn a_look_that_measured_nothing_takes_back_the_one_before() {
    let mut table = full(64 * CASE, 2);
    look(&mut table, (0, 0, 2));
    let nothing = Ask::Look {
        busy: None,
        until: Some(100),
    };
    assert!(starts(&mut table, "run", nothing));
    assert!(!starts(&mut table, "b", case(2)));
}

#[test]
fn a_look_helps_only_a_case_that_waits_while_every_slot_is_held() {
    let mut table = table(64 * CASE, 2);
    assert!(starts(&mut table, "a", case(1)));
    look(&mut table, (0, 0, 2));
    assert!(starts(&mut table, "a", case(1)), "the run's second thread");
    assert!(
        !starts(&mut table, "a", case(1)),
        "one was free at the look"
    );
    granted(&mut table, "a", Ask::NoCase { place: 1 });
    look(&mut table, (0, 0, 2));
    assert!(!starts(&mut table, "a", case(1)), "none waited at the look");
}

#[test]
fn the_memory_says_how_many_cases_go_beyond_the_slots() {
    let mut table = full(3 * CASE + CASE / 2, 2);
    for goes in [true, false, false] {
        look(&mut table, (0, 0, 2));
        assert_eq!(starts(&mut table, "b", case(2)), goes);
    }
    assert!(table.held(true).bytes <= table.allowance.memory);
}

/// A suite, or a doctest call, that holds its slots and sleeps: three eighths of the slots go to cases
/// beside it, one for each look that finds a core idle. Each one is marked, because it runs at a low
/// priority. Once only cases run, those beyond the slots are no guests.
#[test]
fn a_few_cases_are_guests_on_the_cores_that_a_suite_leaves_idle() {
    for (long, held) in [(suite(0, 8, CASE), 8), (doctests(0, 1, 1), 1)] {
        let mut table = table(64 * CASE, 8);
        assert!(starts(&mut table, "s", long));
        for _ in held..8 {
            let own = granted(&mut table, "a", case(1)).expect("a slot is free");
            assert!(!own.guest);
        }
        assert!(!starts(&mut table, "a", case(1)));
        look(&mut table, (701, 0, 8));
        assert!(!starts(&mut table, "a", case(1)), "the suite is awake");
        for guest in 0..5 {
            look(&mut table, (0, 0, 8));
            let room = granted(&mut table, "a", case(1));
            assert_eq!(room.is_some_and(|room| room.guest), guest < 3, "{guest}");
            assert!(!starts(&mut table, "a", case(1)), "one for each look");
        }
        assert_eq!(in_use(&mut table), 8, "a guest holds no thread of the run");
        granted(&mut table, "s", Ask::LongEnded);
        assert_eq!(
            in_use(&mut table),
            8.min(8 - held + 3),
            "each has its thread"
        );
        while starts(&mut table, "a", case(1)) {}
        assert_eq!(table.held(true).slots, 8.max(8 - held + 3));
        look(&mut table, (0, 0, 8));
        let room = granted(&mut table, "a", case(1)).expect("only cases run");
        assert!(!room.guest);
    }
}

/// A case that failed the last time is no guest. While a suite holds every slot, the end of no case
/// gives it one, so it keeps no other from being a guest meanwhile.
#[test]
fn a_repeated_case_keeps_no_guest_back_while_a_suite_holds_every_slot() {
    for (slots, goes) in [(8, true), (7, false)] {
        let mut table = table(8 * CASE, 8);
        assert!(starts(&mut table, "s", suite(0, slots, CASE)));
        for _ in slots..8 {
            assert!(starts(&mut table, "a", case(1)));
        }
        look(&mut table, (0, 0, 8));
        assert!(!starts(&mut table, "c", failed_before(3)));
        assert!(!starts(&mut table, "b", case(2)), "none waited at the look");
        look(&mut table, (0, 0, 8));
        assert!(!starts(&mut table, "c", failed_before(3)));
        assert_eq!(starts(&mut table, "b", case(2)), goes, "{slots}");
    }
}

/// A doctest call compiles, so it leaves no core idle.
#[test]
fn a_doctest_call_starts_on_a_slot_of_its_own() {
    let mut table = full(64 * CASE, 2);
    let call = Ask::Case {
        ready: 1,
        place: 2,
        next: Next::Doctest,
        each: JOB,
        job: Some(JOB),
    };
    look(&mut table, (0, 0, 2));
    assert!(!starts(&mut table, "b", call));
    granted(&mut table, "a", CASE_ENDED);
    assert_eq!(
        granted(&mut table, "b", call).map(|room| room.jobs),
        Some(1)
    );
}

#[test]
fn a_doctest_on_one_slot_only_borrows_a_free_build_turn() {
    let mut table = table(32 * JOB, 8);
    let either = |place| Ask::Case {
        ready: 1,
        place,
        next: ANY,
        each: CASE,
        job: Some(JOB),
    };
    assert_eq!(jobs(&mut table, "builder", build(0, 4)), Some(4));
    let native = granted(&mut table, "first", either(1)).unwrap();
    assert_eq!(native.jobs, 0, "only native cases may join the build");
    granted(&mut table, "builder", Ask::LongEnded);
    let doc = granted(&mut table, "first", either(1)).unwrap();
    assert_eq!(doc.jobs, 1);
    assert_eq!(jobs(&mut table, "other", either(3)), Some(0));
    assert!(!starts(&mut table, "late", build(2, 4)));
    granted(&mut table, "first", Ask::CaseEnded { room: native });
    assert!(!starts(&mut table, "late", build(2, 4)));
    granted(&mut table, "first", Ask::CaseEnded { room: doc });
    assert_eq!(jobs(&mut table, "late", build(2, 4)), Some(4));
}

/// A case that failed the last time meets no more load than the run's threads allow: it waits for a
/// slot of its own, and while it waits or runs no other goes beyond the slots.
#[test]
fn no_case_goes_beyond_the_slots_beside_one_that_failed_the_last_time() {
    let mut table = full(64 * CASE, 2);
    look(&mut table, (0, 0, 2));
    assert!(
        !starts(&mut table, "c", failed_before(3)),
        "not beyond them"
    );
    assert!(!starts(&mut table, "b", case(2)), "it waits and goes first");
    granted(&mut table, "a", CASE_ENDED);
    let room = granted(&mut table, "c", failed_before(3)).expect("a slot");
    assert_eq!(room.again, 1);
    look(&mut table, (0, 0, 2));
    assert!(!starts(&mut table, "b", case(2)), "it runs");
    granted(&mut table, "c", Ask::CaseEnded { room });
    assert!(starts(&mut table, "b", case(2)), "its slot is free");
    assert!(starts(&mut table, "b", case(2)), "and none is repeated now");
}

/// A run gives threads back as soon as its own count allows. The cases beyond them hold none.
#[test]
fn a_case_beyond_the_slots_holds_no_thread_of_the_run() {
    let mut table = full(64 * CASE, 2);
    for _ in 0..2 {
        look(&mut table, (0, 0, 2));
        assert!(starts(&mut table, "b", case(2)));
        assert!(!starts(&mut table, "b", case(2)));
    }
    assert_eq!((table.held(true).slots, in_use(&mut table)), (4, 2));
    granted(&mut table, "a", CASE_ENDED);
    assert_eq!(in_use(&mut table), 2, "one of the others takes its thread");
    granted(&mut table, "run", Ask::Width { slots: Some(1) });
    assert_eq!(in_use(&mut table), 2, "two cases have one each");
    look(&mut table, (0, 0, 2));
    assert!(!starts(&mut table, "b", case(2)), "it gives one back first");
    granted(&mut table, "a", CASE_ENDED);
    assert_eq!((table.held(true).slots, in_use(&mut table)), (2, 1));
    granted(&mut table, "b", Ask::Gone);
    assert_eq!((table.held(true).slots, table.beyond), (0, 0));

    let mut table = full(64 * CASE, 2);
    look(&mut table, (0, 0, 2));
    assert!(starts(&mut table, "b", case(2)));
    granted(&mut table, "run", Ask::Width { slots: Some(4) });
    assert_eq!(in_use(&mut table), 3, "there is a thread for each");
}

/// A core that was idle for three threads says nothing for two, so a new look decides.
#[test]
fn a_look_from_before_the_run_lost_a_thread_starts_no_case() {
    let mut table = full(64 * CASE, 3);
    look(&mut table, (0, 0, 3));
    assert!(starts(&mut table, "b", case(2)));
    assert!(!starts(&mut table, "b", case(2)));
    look(&mut table, (0, 0, 3));
    let mut lost = table.clone();
    // The coordinator says its width again and again, and only a smaller one changes anything.
    granted(&mut table, "run", Ask::Width { slots: Some(3) });
    assert!(starts(&mut table, "b", case(2)));

    granted(&mut lost, "run", Ask::Width { slots: Some(2) });
    granted(&mut lost, "a", CASE_ENDED);
    assert_eq!((lost.held(true).slots, in_use(&mut lost)), (3, 2));
    assert!(!starts(&mut lost, "b", case(2)));
    look(&mut lost, (0, 0, 3));
    assert!(starts(&mut lost, "b", case(2)));
}

/// A case may count for less than it takes only so that no thread stays idle for want of memory. A
/// case beyond the threads has none, so it counts in full, also when the run had more threads.
#[test]
fn a_case_beyond_the_slots_counts_in_full_after_the_run_lost_threads() {
    let part = 3 * CASE / 4;
    let allowance = Allowance {
        memory: 3 * CASE,
        most: Some(part),
    };
    let mut table = Table::new(allowance, 4);
    let mut rooms = Vec::new();
    for _ in 0..4 {
        rooms.push(granted(&mut table, "a", case(1)).expect("its thread's part"));
    }
    assert!(!starts(&mut table, "b", case(2)));
    granted(&mut table, "run", Ask::Width { slots: Some(2) });
    for room in rooms.drain(..2) {
        assert_eq!(room.bytes, part);
        granted(&mut table, "a", Ask::CaseEnded { room });
    }
    look(&mut table, (0, 0, 2));
    let beyond = granted(&mut table, "b", case(2)).expect("half of the memory is free");
    assert_eq!(beyond.bytes, CASE);
    look(&mut table, (0, 0, 2));
    assert!(!starts(&mut table, "b", case(2)), "a third of it is left");
    granted(&mut table, "b", Ask::CaseEnded { room: beyond });
    assert_eq!(table.held(true).bytes, 2 * part);
}

/// A suite that waits keeps the room that comes free, so no look lets a case pass it.
#[test]
fn no_case_goes_beyond_the_slots_before_a_suite_that_waits() {
    let mut table = full(64 * CASE, 2);
    assert!(!starts(&mut table, "s", suite(3, 2, CASE)));
    look(&mut table, (0, 0, 2));
    assert!(!starts(&mut table, "b", case(2)));
    granted(&mut table, "a", CASE_ENDED);
    granted(&mut table, "a", CASE_ENDED);
    assert!(starts(&mut table, "s", suite(3, 2, CASE)));
}

/// What the run borrows after a look that found every core idle, in cases.
fn uses(table: &mut Table) -> u64 {
    let look = granted(table, "run", IDLE).expect("an answer");
    assert_eq!(look.bytes % CASE, 0, "{look:?}");
    look.bytes / CASE
}

fn lend(table: &mut Table, cases: u64) -> u64 {
    let bytes = cases * CASE;
    let uses = granted(table, "run", Ask::Lent { bytes }).expect("an answer");
    uses.bytes / CASE
}

/// The memory of the run holds its two cases. The next one starts on memory that it borrows, and that
/// goes back once enough cases ended.
#[test]
fn a_case_beyond_the_runs_memory_starts_on_a_loan() {
    let mut table = full(2 * CASE, 2);
    let busy = Some(Busy {
        run: 150,
        machine: 0,
        usual: 2,
    });
    let until = Some(100);
    let look = granted(&mut table, "run", Ask::Look { busy, until });
    assert_eq!(look.expect("an answer").bytes, 0, "no core is idle");
    assert_eq!(uses(&mut table), 1);
    assert!(!starts(&mut table, "b", case(2)), "it is not lent yet");
    assert_eq!(lend(&mut table, 1), 0, "nothing uses it yet");
    assert!(starts(&mut table, "b", case(2)));
    assert_eq!(uses(&mut table), 1, "no case waits");
    assert!(!starts(&mut table, "b", case(2)));
    assert_eq!(uses(&mut table), 2);
    assert_eq!(lend(&mut table, 0), 1, "the case runs on");
    assert!(!starts(&mut table, "b", case(2)));
    granted(&mut table, "a", CASE_ENDED);
    assert_eq!(lend(&mut table, 0), 0);
    assert!(!starts(&mut table, "b", case(2)), "its own memory is used");
}

#[test]
fn a_look_for_loans_only_can_fill_an_ordinary_slot_but_never_add_one() {
    let mut table = table(CASE, 2);
    let busy = Some(Busy {
        run: 0,
        machine: 0,
        usual: 2,
    });
    let loans = Ask::Look { busy, until: None };
    assert!(starts(&mut table, "a", case(1)));
    assert!(!starts(&mut table, "b", case(2)));
    assert_eq!(granted(&mut table, "run", loans).unwrap().bytes, CASE);
    lend(&mut table, 2);
    assert!(starts(&mut table, "b", case(2)));
    assert!(!starts(&mut table, "c", case(3)));
    assert_eq!(uses(&mut table), 2, "a normal look allows a third case");
    assert_eq!(granted(&mut table, "run", loans).unwrap().bytes, CASE);
    assert!(!starts(&mut table, "c", case(3)));
}

/// A build starts on the run's own memory, because it keeps what it takes for minutes. A case beside
/// it that has a thread and no memory gets a loan too.
#[test]
fn only_cases_use_a_loan() {
    let mut table = table(4 * JOB, 4);
    granted(&mut table, "run", Ask::Lent { bytes: 8 * JOB });
    assert_eq!(jobs(&mut table, "a", build(0, 16)), Some(3));
    granted(&mut table, "run", Ask::Lent { bytes: 0 });
    assert!(starts(&mut table, "b", case(1)));
    assert!(!starts(&mut table, "b", case(1)));
    let lacks = granted(&mut table, "run", IDLE).expect("an answer").bytes;
    assert_eq!(lacks, 3 * JOB + 2 * CASE - 4 * JOB);
    granted(&mut table, "run", Ask::Lent { bytes: lacks });
    assert!(starts(&mut table, "b", case(1)));
    granted(&mut table, "a", Ask::LongEnded);
    assert_eq!(uses(&mut table), 0, "its own memory holds both cases");
}

/// What the run gets of its own can be a loan that it had, so nothing counts twice.
#[test]
fn memory_of_its_own_takes_the_place_of_a_loan() {
    let mut table = table(2 * CASE, 2);
    lend(&mut table, 2);
    let table = table.raised(gate(3 * CASE));
    assert_eq!((table.allowance.memory, table.lent), (3 * CASE, CASE));
    assert_eq!(table.raised(gate(8 * CASE)).lent, 0);
}

#[test]
fn a_case_taking_the_doctest_slot_returns_the_extra_memory_at_once() {
    let gib = 1024 * MIB;
    let mut table = Table::new(plain_run(2 * gib, 2), 2);
    let either = Ask::Case {
        ready: 1,
        place: 0,
        next: ANY,
        each: CASE,
        job: Some(JOB),
    };
    let doc = granted(&mut table, "a", either).unwrap();
    assert_eq!(doc.jobs, 1);
    let native = granted(&mut table, "a", case(0)).unwrap();
    assert!(!starts(&mut table, "b", case(1)));
    assert_eq!(uses(&mut table), 1);
    lend(&mut table, 1);
    let extra = granted(&mut table, "b", case(1)).unwrap();
    assert_eq!(extra.bytes, CASE);
    assert!(!starts(&mut table, "b", case(1)));
    granted(&mut table, "a", Ask::CaseEnded { room: doc });
    assert_eq!(table.held(true).bytes, 2 * gib);
    assert_eq!(uses(&mut table), 1, "one loan still covers the next case");
    let last = granted(&mut table, "b", case(1)).unwrap();
    assert_eq!(table.held(true).bytes, 2 * gib + CASE);
    granted(&mut table, "b", Ask::CaseEnded { room: extra });
    assert_eq!(lend(&mut table, 0), 0);
    assert_eq!(table.held(true).bytes, 2 * gib);
    granted(&mut table, "a", Ask::CaseEnded { room: native });
    granted(&mut table, "b", Ask::CaseEnded { room: last });
    assert_eq!(table.held(true), Room::default());
}

#[test]
fn a_doctest_never_requests_or_consumes_a_loan() {
    let mut table = table(2 * CASE, 3);
    assert!(starts(&mut table, "a", case(0)));
    assert!(starts(&mut table, "a", case(0)));
    let only = Ask::Case {
        ready: 1,
        place: 1,
        next: Next::Doctest,
        each: JOB,
        job: Some(JOB),
    };
    assert!(!starts(&mut table, "b", only));
    assert_eq!(granted(&mut table, "run", IDLE).unwrap().bytes, 0);
    lend(&mut table, 2);
    assert!(!starts(&mut table, "b", only));
    let either = Ask::Case {
        ready: 1,
        place: 1,
        next: ANY,
        each: CASE,
        job: Some(JOB),
    };
    assert_eq!(jobs(&mut table, "b", either), Some(0));
}

#[test]
fn a_case_can_use_an_idle_core_when_its_doctest_cannot() {
    let mut table = full(64 * CASE, 2);
    let either = Ask::Case {
        ready: 1,
        place: 2,
        next: ANY,
        each: CASE,
        job: Some(JOB),
    };
    look(&mut table, (0, 0, 2));
    assert_eq!(jobs(&mut table, "b", either), Some(0));
}

#[test]
fn a_compiler_job_cannot_displace_two_native_cases() {
    let mut table = table(2 * CASE, 2);
    let either = Ask::Case {
        ready: 1,
        place: 0,
        next: ANY,
        each: CASE,
        job: Some(JOB),
    };
    assert_eq!(jobs(&mut table, "a", either), Some(0));
    assert_eq!(jobs(&mut table, "a", either), Some(0));
}
