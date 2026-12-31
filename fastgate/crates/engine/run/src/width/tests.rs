use super::{Held, Load, Ready, leaf_width, useful_width};
use fastgate_schedule::run_table::{Allowance, Answer, Ask, Long, Table};
use fastgate_workspace::config::keys::target::RunIgnored;
use fastgate_workspace::config::{
    GoTest, PytestShare, PytestWorkers, RunKind, RustBuild, RustTargets, RustTest, Suite, SuiteTool,
};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;

fn go(parallel: bool) -> RunKind {
    RunKind::Go(GoTest {
        packages: vec!["./...".into()],
        trimpath: None,
        parallel,
    })
}

fn rust(parallel: bool) -> RunKind {
    RunKind::Rust(RustTest {
        build: RustBuild {
            manifest: "Cargo.toml".into(),
            manifest_declared: "Cargo.toml".into(),
            packages: vec!["a".into()],
            features: Vec::new(),
            target_dir: None,
            profile: None,
            settings: Default::default(),
            targets: RustTargets::default(),
            group: None,
        },
        doc_only: false,
        case_prefixes: Vec::new(),
        names: Default::default(),
        flags: Vec::new(),
        run_ignored: RunIgnored::Default,
        parallel,
        data_readers: None,
    })
}

fn command(parallel: bool) -> RunKind {
    RunKind::Command {
        argv: vec!["true".into()],
        junit: false,
        parallel: parallel.then_some(true),
    }
}

/// A ready leaf by its name.
type Leaf<'a> = (&'static str, Ready<'a>);

/// What a run on `width` threads of whose leaves some hold `taken`, with what they and the tests that
/// take one each still have to do.
fn starts<'a>(
    width: u32,
    (taken, held): (u32, &[Held]),
    ready: impl IntoIterator<Item = Leaf<'a>>,
    ends_first: impl Fn(&'static str, Option<&'static str>, u32) -> bool,
) -> BTreeMap<&'static str, u32> {
    let (names, ready): (Vec<_>, Vec<_>) = ready.into_iter().unzip();
    let load = Load::of(width, held, &ready);
    let memory = Allowance {
        memory: 1 << 40,
        most: None,
    };
    let mut table = Table::new(memory, width);
    let mut ask = |name: &str, place: usize, slots: u32, passes: bool| {
        let work = Long::Suite {
            slots,
            processes: 0,
            each: 0,
        };
        let place = u32::try_from(place).unwrap();
        let ask = Ask::Long {
            place,
            work,
            passes,
        };
        let (next, answer) = table.next(name, ask).expect("the table takes it");
        table = next;
        matches!(answer, Answer::Granted(_))
    };
    assert!(ask("others", 0, taken, false), "the others hold theirs");
    let (mut taken, mut waits) = (taken, false);
    let mut got = Vec::new();
    for (at, (name, leaf)) in names.into_iter().zip(&ready).enumerate() {
        let last = got.last().map(|(name, _)| *name);
        let first = got.first().map(|(name, _)| *name);
        let ends = |times| ends_first(name, last, times);
        let free = load.free(taken);
        let slots = load.number(leaf, &ready[at + 1..], free, ends);
        let passes = waits && ends_first(name, first, 1);
        if slots > free && slots <= free + load.kept() {
            waits = true;
            continue;
        }
        match ask(name, at + 1, slots, passes) {
            true => {
                taken += slots;
                got.push((name, slots));
            }
            false => waits = true,
        }
    }
    got.into_iter().collect()
}

fn widths(
    width: u32,
    active: &[u32],
    ready: &[(&'static str, RunKind)],
) -> BTreeMap<&'static str, u32> {
    let ready = ready.iter().map(|(name, kind)| new(name, kind));
    starts(width, held(active), ready, |_, _, _| false)
}

/// Threads that are taken, and nobody knows for how long.
fn held(threads: &[u32]) -> (u32, &'static [Held]) {
    let one = |_: &u32| Held {
        left: None,
        by_test: false,
    };
    let held: Vec<_> = threads.iter().map(one).collect();
    (threads.iter().sum(), held.leak())
}

/// A ready leaf of which nothing is known.
fn new<'a>(id: &'static str, kind: &'a RunKind) -> Leaf<'a> {
    let ready = Ready {
        kind,
        work: None,
        at_least: false,
        cases: None,
    };
    (id, ready)
}

/// A ready leaf that takes `seconds` on one thread.
fn sized<'a>(id: &'static str, kind: &'a RunKind, seconds: u64) -> Leaf<'a> {
    let ready = Ready {
        work: Some(Duration::from_secs(seconds)),
        ..new(id, kind).1
    };
    (id, ready)
}

#[test]
fn a_leaf_can_use_every_thread_unless_it_runs_one_thing_at_a_time() {
    for kind in [command(true), go(true), rust(true)] {
        assert_eq!(leaf_width(&kind), u32::MAX, "{kind:?}");
    }
    for kind in [command(false), go(false), rust(false)] {
        assert_eq!(leaf_width(&kind), 1, "{kind:?}");
    }
}

/// `count` equal ready leaves on a lease of 39 threads: how many start, and the widths they get.
fn equal(count: usize, work: Option<u64>) -> (usize, u32, u32) {
    let go = go(true);
    let names: Vec<&'static str> = (0..count).map(|n| &*format!("t{n:02}").leak()).collect();
    let ready = names.iter().map(|name| match work {
        Some(seconds) => sized(name, &go, seconds),
        None => new(name, &go),
    });
    let split = starts(39, (0, &[]), ready, |_, _, _| false);
    let least = split.values().min().expect("one starts");
    let most = split.values().max().expect("one starts");
    (split.len(), *least, *most)
}

/// A run ends soonest when its targets end together. Half of the lease for each would let two of
/// ninety run at once, and most of the threads would do nothing.
#[test]
fn of_many_equal_leaves_as_many_start_as_there_are_threads() {
    assert_eq!(equal(90, Some(4)), (39, 1, 1));
    assert_eq!(equal(39, Some(4)), (39, 1, 1));
    assert_eq!(equal(10, Some(4)), (10, 3, 4));
    assert_eq!(equal(2, Some(4)), (2, 19, 20));
    assert_eq!(equal(1, Some(4)), (1, 39, 39));
}

/// A leaf of which nothing is known can be one long test or a thousand. On the square root of the
/// lease it is at most so many times slower than on all of it, and at most so many times fewer run
/// than could.
#[test]
fn leaves_of_which_nothing_is_known_start_on_the_root_of_the_lease() {
    assert_eq!(equal(90, None), (5, 7, 8));
    assert_eq!(equal(6, None), (5, 7, 8));
    assert_eq!(equal(4, None), (4, 9, 10), "an even part is more");
    assert_eq!(equal(1, None), (1, 39, 39));
    let ready = [("a", go(true)), ("b", go(true)), ("c", go(true))];
    let split = widths(8, &[], &ready);
    assert_eq!(split, BTreeMap::from([("a", 4), ("b", 4)]));
    let split = widths(8, &[2], &ready);
    assert_eq!(split, BTreeMap::from([("a", 3), ("b", 3)]));
}

/// The tests of `ui` take 90 s, and its tool loads their files for much longer, so `ui` is the last to
/// end. The second numbers are those of a real run: a suite of 506 s beside such a part and two
/// commands that run.
#[test]
fn a_leaf_of_which_only_the_least_is_known_starts_on_the_root_too() {
    let (suite, one) = (go(true), command(false));
    let at_least = |id, seconds| {
        let at_least = true;
        let ready = sized(id, &suite, seconds).1;
        (id, Ready { at_least, ..ready })
    };
    let of = |held: &[Held], ready: Vec<Leaf<'_>>| {
        let taken = u32::try_from(held.len()).unwrap();
        starts(8, (taken, held), ready, |_, _, _| false)
    };
    let known = vec![
        at_least("ui", 90),
        at_least("api", 10),
        sized("server", &suite, 200),
        sized("types", &one, 30),
        sized("lint", &one, 20),
    ];
    let ui = of(&[], known)["ui"];
    assert!(ui >= 3, "as when nobody knows its time: {ui}");
    let runs = [185, 14].map(|left| Held {
        left: Some(Duration::from_secs(left)),
        by_test: false,
    });
    let ready = vec![
        sized("large", &suite, 506),
        at_least("part", 24),
        sized("web", &suite, 58),
        sized("types", &one, 14),
        sized("scripts", &one, 12),
        sized("lint", &one, 9),
    ];
    assert!(of(&runs, ready)["large"] >= 3);
}

/// Half of an odd lease, rounded up, twice is more than the lease. So a second target waited until
/// the first had ended, and the first got every thread.
#[test]
fn wide_targets_start_beside_each_other_on_an_odd_lease_too() {
    for width in 2..=64 {
        for (a, b) in [(go(true), go(true)), (command(true), command(true))] {
            let alone = widths(width, &[], &[("a", a.clone())]);
            assert_eq!(alone, BTreeMap::from([("a", width)]), "one alone");
            let two = widths(width, &[], &[("a", a), ("b", b)]);
            let (more, fewer) = (width.div_ceil(2), width / 2);
            let even = BTreeMap::from([("a", more), ("b", fewer)]);
            assert_eq!(two, even, "{width} threads");
        }
    }
    let go = go(true);
    let start = |width| {
        let ready = ["a", "b", "c", "d", "e", "f", "g", "h", "i"].map(|name| new(name, &go));
        starts(width, (0, &[]), ready, |_, _, _| false).len()
    };
    let started = [3, 5, 7, 8, 21, 22, 39, 40, 63, 64].map(start);
    assert_eq!(started, [3, 2, 2, 2, 4, 4, 5, 5, 7, 8]);
}

/// The large one ends last whatever the small ones get, so it gets all that they do not need. When
/// it comes to a lease that others hold, it waits for no more than half.
#[test]
fn one_large_suite_gets_nearly_all_threads_beside_small_ones() {
    let go = go(true);
    let start = |free: &[u32]| {
        let small = ["b", "c", "d", "e", "f"].map(|name| sized(name, &go, 2));
        let ready = [sized("a", &go, 600)].into_iter().chain(small);
        // Those that hold the others end soon.
        let one = |_: &u32| Held {
            left: Some(Duration::from_secs(1)),
            by_test: false,
        };
        let held: Vec<_> = free.iter().map(one).collect();
        starts(39, (free.iter().sum(), &held), ready, |_, _, _| false)
    };
    assert_eq!(start(&[]), BTreeMap::from([("a", 38), ("b", 1)]));
    assert_eq!(start(&[19]), BTreeMap::from([("a", 20)]));
    assert!(start(&[20]).is_empty(), "it waits for half");
}

/// A leaf that starts beside others gets its part of all the work, also of what the running ones
/// still have. Otherwise the last of many would wait until half of the lease is free.
#[test]
fn the_work_of_running_leaves_counts_too() {
    let go = go(true);
    let start = |left: u64| {
        let one = || Held {
            left: Some(Duration::from_secs(left)),
            by_test: false,
        };
        let held: Vec<_> = std::iter::repeat_with(one).take(38).collect();
        starts(39, (38, &held), [sized("last", &go, 10)], |_, _, _| false)
    };
    assert_eq!(start(10), BTreeMap::from([("last", 1)]));
    assert!(start(0).is_empty(), "threads come free at once");
    // Nobody knows how long the others still take, so each counts as much as this one.
    let last = starts(39, held(&[1; 38]), [sized("last", &go, 10)], |_, _, _| {
        false
    });
    assert_eq!(last, BTreeMap::from([("last", 1)]));
}

/// The spare threads go where they shorten the run: to the leaf that would end last on what it has.
#[test]
fn spare_threads_go_to_the_leaf_that_would_end_last() {
    let (go, jest) = (go(true), suite(SuiteTool::Jest, true));
    let ready = [sized("long", &go, 58), sized("short", &go, 22)];
    let widths = starts(8, (0, &[]), ready, |_, _, _| false);
    assert_eq!(widths, BTreeMap::from([("long", 6), ("short", 2)]));
    // Two tests can use two threads, however long they take.
    let cases = NonZeroU32::new(2);
    let few = Ready {
        cases,
        ..sized("few", &jest, 90).1
    };
    let ready = [("few", few), sized("many", &go, 10)];
    let widths = starts(8, (0, &[]), ready, |_, _, _| false);
    assert_eq!(widths, BTreeMap::from([("few", 2), ("many", 6)]));
}

#[test]
fn a_leaf_with_few_tests_passes_the_rest_on() {
    let (jest, go) = (suite(SuiteTool::Jest, true), go(true));
    let ready = [with_tests("a", &jest, 2), new("b", &go)];
    let split = starts(8, held(&[2]), ready, |_, _, _| false);
    assert_eq!(split, BTreeMap::from([("a", 2), ("b", 4)]));
}

#[test]
fn a_leaf_that_does_not_fit_holds_back_unproven_work() {
    let ready = [("a", go(true)), ("b", go(true)), ("c", command(false))];
    let split = widths(6, &[3], &ready);
    assert_eq!(split, BTreeMap::from([("a", 3)]));
    let split = widths(6, &[4], &ready);
    assert!(split.is_empty(), "the short one does not pass the first");
}

/// A leaf whose width is fixed for its whole run never starts below half of what it can use, because
/// it could not take more threads later, and never waits for more than half, because the wait for the
/// rest is unknown. Half bounds the loss at twice the time either way.
#[test]
fn a_leaf_that_cannot_grow_starts_on_half_of_what_it_can_use() {
    for fixed in [go(true), command(true)] {
        let ready = [("a", fixed)];
        assert!(
            widths(8, &[7], &ready).is_empty(),
            "one spare thread would fix it at one"
        );
        assert_eq!(widths(8, &[4], &ready), BTreeMap::from([("a", 4)]));
        assert_eq!(widths(8, &[1], &ready), BTreeMap::from([("a", 7)]));
    }
    assert_eq!(
        widths(8, &[7], &[("a", command(false))]),
        BTreeMap::from([("a", 1)]),
        "a command that reads no number uses one"
    );
    let jest = suite(SuiteTool::Jest, true);
    let ready = [with_tests("a", &jest, 3)];
    let three = starts(8, held(&[6]), ready, |_, _, _| false);
    assert_eq!(three, BTreeMap::from([("a", 2)]), "half of three is two");
}

#[test]
fn commands_fit_a_smaller_lease_and_share_remaining_cpu() {
    let ready = [
        ("a", command(true)),
        ("b", command(true)),
        ("c", command(true)),
    ];
    assert_eq!(widths(8, &[], &ready[..1]), BTreeMap::from([("a", 8)]));
    assert_eq!(
        widths(8, &[], &ready),
        BTreeMap::from([("a", 4), ("b", 4)]),
        "c waits rather than push a and b below half of what they can use"
    );
    assert_eq!(widths(8, &[4], &ready[..2]), BTreeMap::from([("a", 4)]));
}

#[test]
fn backfill_only_the_jobs_expected_to_finish_before_the_next_release() {
    let ready = [
        ("big", go(true)),
        ("late", command(false)),
        ("quick", command(false)),
        ("extra", command(false)),
    ];
    let ready = ready.iter().map(|(name, kind)| new(name, kind));
    let chosen = starts(8, held(&[6]), ready, |name, lead, _| {
        assert!(lead.is_none_or(|lead| lead == "quick"));
        matches!(name, "quick" | "extra")
    });
    assert_eq!(chosen, BTreeMap::from([("quick", 1), ("extra", 1)]));
}

#[test]
fn the_first_job_that_starts_can_close_the_backfill_window() {
    let (go, one) = (go(true), command(false));
    let start = |beside: &'static str| {
        let ready = [
            sized("first", &one, 1),
            sized("wide", &go, 90),
            sized("other", &go, 1),
        ];
        starts(8, held(&[5]), ready, |_, lead, times| {
            times == 1 && lead != Some(beside)
        })
    };
    assert_eq!(start("first"), BTreeMap::from([("first", 1)]));
    let both = BTreeMap::from([("first", 1), ("other", 2)]);
    assert_eq!(start("nobody"), both);
}

/// Commands wait for half of what they can use, unless they end before more comes free.
#[test]
fn a_command_waits_for_half_of_its_threads_and_not_for_all() {
    let command = command(true);
    let assign = |used, ends| {
        let jobs = ["a", "b"].map(|name| new(name, &command));
        starts(4, held(&[used]), jobs, |_, _, _| ends)
    };
    assert_eq!(assign(0, false), BTreeMap::from([("a", 2), ("b", 2)]));
    assert_eq!(assign(2, false), BTreeMap::from([("a", 2)]));
    assert!(assign(3, false).is_empty());
    assert_eq!(assign(3, true), BTreeMap::from([("a", 1)]));
}

fn suite(tool: SuiteTool, parallel: bool) -> RunKind {
    RunKind::Suite(Suite {
        tool,
        launcher: Vec::new(),
        args: Vec::new(),
        paths: Vec::new(),
        executable: None,
        parallel,
    })
}

fn pytest(split: bool) -> SuiteTool {
    with_workers(split, PytestWorkers::Fixed(0))
}

fn with_workers(split: bool, workers: PytestWorkers) -> SuiteTool {
    let share = match workers {
        PytestWorkers::Fixed(0) if split => PytestShare::Files,
        PytestWorkers::Fixed(0) => PytestShare::Unknown,
        _ => PytestShare::Tests,
    };
    SuiteTool::Pytest {
        split,
        workers,
        share,
    }
}

/// One pytest runs one test after another, so it holds one thread, and with workers of its own one for
/// each. Only when it asks how many it may start can it use every thread.
#[test]
fn a_whole_pytest_uses_a_thread_for_each_worker_that_it_starts() {
    use PytestWorkers::{Fixed, Open, Told};
    const ALL: u32 = u32::MAX;
    for (workers, whole, split) in [
        (Fixed(0), 1, ALL),
        (Fixed(1), 1, 1),
        (Fixed(4), 4, 4),
        (Told(ALL), ALL, ALL),
        (Told(3), 3, 3),
        (Open, ALL, ALL),
    ] {
        let width = |files, parallel| leaf_width(&suite(with_workers(files, workers), parallel));
        assert_eq!(
            [width(false, true), width(true, true)],
            [whole, split],
            "{workers:?}"
        );
        assert_eq!(width(false, false), 1, "{workers:?}, one after another");
    }
}

/// The numbers are those of a real run: pytest's tests take 332 s on one thread, those of nine Rust
/// targets 2,015 s. Its part is 1.1 of eight threads. On one it would end 40 s after all the others,
/// and nobody could help it then, so it gets two.
#[test]
fn a_suite_leaves_threads_for_the_tests_that_take_one_each() {
    let told = suite(with_workers(false, PytestWorkers::Told(u32::MAX)), true);
    let one = suite(pytest(false), true);
    let by_test = |left: Option<u64>| Held {
        left: left.map(Duration::from_secs),
        by_test: true,
    };
    let start =
        |ready: Leaf<'_>, held: &[Held]| starts(8, (0, held), [ready], |_, _, _| false)["api"];
    let api = || sized("api", &told, 332);
    assert_eq!(start(api(), &[]), 8, "nobody else has work");
    assert_eq!(start(api(), &[by_test(Some(2_015))]), 2);
    assert_eq!(start(api(), &[by_test(Some(8_000))]), 1);
    assert_eq!(start(api(), &[by_test(Some(700)), by_test(Some(300))]), 2);
    assert_eq!(start(api(), &[by_test(Some(332))]), 4, "half of it each");
    assert_eq!(
        start(api(), &[by_test(Some(1))]),
        7,
        "one always stays free"
    );
    assert_eq!(start(api(), &[by_test(Some(0))]), 8, "they have ended");
    assert_eq!(start(sized("api", &one, 332), &[by_test(Some(1))]), 1);
    // Nothing is known of the suite, or of anything: at most half, and never all.
    let unknown = || new("api", &told);
    assert_eq!(start(unknown(), &[by_test(Some(2_015))]), 4);
    let nine: Vec<_> = (0..9).map(|_| by_test(None)).collect();
    assert_eq!(start(unknown(), &nine), 3);
    // Suites that use a thread each leave one too.
    let many = ["a", "b", "c", "d", "e", "f", "g", "h", "i"].map(|id| sized(id, &one, 60));
    let started = starts(8, (0, &[by_test(Some(60))]), many, |_, _, _| false);
    assert_eq!(started.len(), 7);
}

fn with_tests<'a>(id: &'static str, kind: &'a RunKind, cases: u32) -> Leaf<'a> {
    let cases = NonZeroU32::new(cases);
    let ready = new(id, kind).1;
    (id, Ready { cases, ..ready })
}

/// A suite starts a process for each thread, so one with three tests takes three of them and leaves
/// the others to its peers. A build in front of the tests can use every thread for one test.
#[test]
fn a_suite_takes_no_more_threads_than_it_has_tests() {
    let jest = suite(SuiteTool::Jest, true);
    let cases = NonZeroU32::new(3);
    assert_eq!(useful_width(&jest, cases), 3);
    assert_eq!(useful_width(&jest, None), u32::MAX);
    assert_eq!(useful_width(&suite(SuiteTool::Jest, false), cases), 1);
    assert_eq!(useful_width(&go(true), cases), u32::MAX, "Go builds first");
    assert_eq!(useful_width(&command(true), cases), u32::MAX);
    let four = suite(with_workers(false, PytestWorkers::Fixed(4)), true);
    assert_eq!(
        useful_width(&four, cases),
        4,
        "pytest starts all four anyway"
    );
    let told = suite(with_workers(false, PytestWorkers::Told(4)), true);
    assert_eq!(useful_width(&told, cases), 3);

    let ready = || {
        let few = with_tests("few", &jest, 3);
        let many = with_tests("many", &jest, 900);
        [few, many, with_tests("one", &jest, 1)]
    };
    let split = |active: &[u32]| starts(8, held(active), ready(), |_, _, _| false);
    assert_eq!(
        split(&[]),
        BTreeMap::from([("few", 3), ("many", 4), ("one", 1)])
    );
    assert_eq!(split(&[6]), BTreeMap::from([("few", 2)]), "half of three");
    assert!(split(&[7]).is_empty(), "nobody passes the one that waits");
}

/// Waiting wins nothing when the leaf ends on the free threads before any other comes free.
#[test]
fn a_leaf_starts_on_fewer_threads_only_when_it_ends_before_more_come_free() {
    let (jest, command) = (suite(SuiteTool::Jest, true), command(true));
    let asked = std::cell::RefCell::new(Vec::new());
    let start = |ready: Leaf<'_>, active: u32, ends: bool| {
        starts(8, held(&[active]), [ready], |_, _, times| {
            asked.borrow_mut().push(times);
            ends
        })
    };
    assert!(start(new("a", &jest), 5, false).is_empty());
    let narrow = BTreeMap::from([("a", 3)]);
    assert_eq!(start(new("a", &jest), 5, true), narrow);
    assert_eq!(start(new("a", &command), 5, true), narrow);
    // On three threads, what eight did at once takes three rounds.
    assert_eq!(asked.take(), [3, 3, 3]);
    let tested = with_tests("a", &jest, 5);
    assert_eq!(start(tested, 6, true), BTreeMap::from([("a", 2)]));
    assert_eq!(asked.take(), [3], "five tests on two threads");
    assert_eq!(start(new("a", &jest), 4, true).len(), 1);
    assert!(asked.take().is_empty(), "half of the lease needs no reason");
}

/// Of the leaves that start beside it, the shortest frees its threads first. Leaves come longest first,
/// so that is the last one.
#[test]
fn a_narrow_start_must_end_before_the_shortest_leaf_beside_it() {
    let jest = suite(SuiteTool::Jest, true);
    let ready = [("long", 3), ("short", 2), ("late", 8)];
    let ready = ready.map(|(name, cases)| with_tests(name, &jest, cases));
    let beside = std::cell::Cell::new(None);
    let split = starts(7, (0, &[]), ready, |id, other, _| {
        assert_eq!(id, "late");
        beside.set(other);
        false
    });
    assert_eq!(split, BTreeMap::from([("long", 3), ("short", 2)]));
    assert_eq!(beside.get(), Some("short"));
}

/// Nobody tells an unsplit pytest a number, so there is no width that could stay narrow.
#[test]
fn a_tool_that_takes_no_width_starts_on_any_free_thread() {
    let one = suite(pytest(false), true);
    assert_eq!(widths(8, &[7], &[("a", one)]), BTreeMap::from([("a", 1)]));
    assert!(widths(8, &[7], &[("a", suite(pytest(true), true))]).is_empty());
}

#[test]
fn a_capped_suite_never_exceeds_its_ceiling_or_steals_the_rust_slot() {
    let serial = suite(SuiteTool::Jest, false);
    let leaf = sized("b", &serial, 10);
    let rust = || Held {
        left: Some(Duration::from_secs(60)),
        by_test: true,
    };
    let load = Load::of(8, &[rust()], &[leaf.1]);
    assert_eq!(load.free(7), 0);
    let ready = sized("b", &serial, 10);
    let asked = load.number(&ready.1, &[], load.free(7), |_| false);
    assert_eq!(asked, 1, "parallel: false ceiling is 1, never 2");
    assert!(
        starts(8, (7, &[rust()]), [sized("b", &serial, 10)], |_, _, _| {
            false
        })
        .is_empty(),
        "must not steal the 8th slot kept for Rust"
    );
    assert_eq!(
        starts(8, (6, &[rust()]), [sized("b", &serial, 10)], |_, _, _| {
            false
        }),
        BTreeMap::from([("b", 1)]),
        "gets 1 slot once 6 are held, leaving 1 for Rust"
    );
}
