use super::{Held, Ready, leaf_width, split, useful_width, width_beside};
use fastgate_workspace::config::keys::target::RunIgnored;
use fastgate_workspace::config::{
    GoTest, PytestWorkers, RunKind, RustBuild, RustTargets, RustTest, Suite, SuiteTool,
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
        case_wrap: Vec::new(),
        filter: None,
        case_prefixes: Vec::new(),
        names: Default::default(),
        flags: Vec::new(),
        run_ignored: RunIgnored::Default,
        data_readers: None,
        parallel,
    })
}

fn command(parallel: bool) -> RunKind {
    RunKind::Command {
        argv: vec!["true".into()],
        junit: false,
        parallel: parallel.then_some(true),
    }
}

fn widths(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: &[(&'static str, RunKind)],
) -> BTreeMap<&'static str, u32> {
    split(
        width,
        &held(active),
        parallel,
        ready.iter().map(|(name, kind)| new(name, kind)),
        |_, _, _| false,
    )
}

/// Threads that are taken, and nobody knows for how long.
fn held(threads: &[u32]) -> Vec<Held> {
    let one = |threads: &u32| Held {
        threads: *threads,
        left: None,
        by_test: false,
    };
    threads.iter().map(one).collect()
}

/// A ready leaf of which nothing is known.
fn new<'a>(id: &'static str, kind: &'a RunKind) -> Ready<'a, &'static str> {
    Ready {
        id,
        kind,
        work: None,
        at_least: false,
        cases: None,
        copies: 1,
        least: 1,
    }
}

/// A ready leaf that takes `seconds` on one thread.
fn sized<'a>(id: &'static str, kind: &'a RunKind, seconds: u64) -> Ready<'a, &'static str> {
    Ready {
        work: Some(Duration::from_secs(seconds)),
        ..new(id, kind)
    }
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

/// A leaf starts one process for each copy of its resources, so three copies use three threads and no
/// more. A command need not say that it does. One of pytest's processes only waits for the others,
/// and with a single copy pytest is one process, which runs one test after another.
#[test]
fn a_leaf_with_fixed_copies_uses_a_thread_for_each_that_works() {
    let says = |parallel| RunKind::Command {
        argv: vec!["x".into()],
        junit: false,
        parallel,
    };
    for (kind, alone, beside) in [
        (says(Some(true)), u32::MAX, 3),
        (says(None), 1, 3),
        (says(Some(false)), 1, 1),
        (suite(pytest(false), true), 1, 2),
        (suite(pytest(false), false), 1, 1),
    ] {
        let widths = [1, 3].map(|copies| width_beside(&kind, copies));
        assert_eq!(widths, [alone, beside], "{kind:?}");
    }
}

/// When other targets fund its builds a Rust target starts on one thread, so three targets that
/// each may use the whole lease start together instead of one after another.
#[test]
fn rust_targets_that_could_use_the_whole_lease_start_side_by_side() {
    let ready = [("a", rust(true)), ("b", rust(true)), ("c", rust(true))];
    let split = widths(8, &[], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 3), ("b", 3), ("c", 2)]));
    const NAMES: [&str; 10] = ["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"];
    let many: Vec<_> = NAMES.iter().map(|name| (*name, rust(true))).collect();
    let split = widths(8, &[], true, &many);
    assert_eq!(
        split.len(),
        8,
        "one thread each, as many as the lease holds"
    );
    assert!(split.values().all(|width| *width == 1), "{split:?}");
}

/// `count` equal ready leaves on a lease of 39 threads: how many start, and the widths they get.
fn equal(count: usize, work: Option<u64>) -> (usize, u32, u32) {
    let go = go(true);
    let names: Vec<&'static str> = (0..count).map(|n| &*format!("t{n:02}").leak()).collect();
    let ready = names.iter().map(|name| Ready {
        work: work.map(Duration::from_secs),
        ..new(name, &go)
    });
    let split = split(39, &[], true, ready, |_, _, _| false);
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
    let split = widths(8, &[], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 4), ("b", 4)]));
    let split = widths(8, &[2], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 3), ("b", 3)]));
}

/// Half of an odd lease, rounded up, twice is more than the lease. So a second target waited until
/// the first had ended, and the first got every thread.
/// The tests of `ui` take 90 s, and its tool loads their files for much longer, so `ui` is the last to
/// end. The second numbers are those of a real run: a suite of 506 s beside such a part and two
/// commands that run.
#[test]
fn a_leaf_of_which_only_the_least_is_known_starts_on_the_root_too() {
    let (suite, one) = (go(true), command(false));
    let at_least = |id, seconds| Ready {
        at_least: true,
        ..sized(id, &suite, seconds)
    };
    let of = |held: &[Held], ready: Vec<Ready<'_, &'static str>>| {
        split(8, held, true, ready, |_, _, _| false)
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
        threads: 1,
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

#[test]
fn wide_targets_start_beside_each_other_on_an_odd_lease_too() {
    for width in 2..=64 {
        for (a, b) in [(go(true), go(true)), (command(true), command(true))] {
            let alone = widths(width, &[], true, &[("a", a.clone())]);
            assert_eq!(alone, BTreeMap::from([("a", width)]), "one alone");
            let two = widths(width, &[], true, &[("a", a), ("b", b)]);
            let (more, fewer) = (width.div_ceil(2), width / 2);
            let even = BTreeMap::from([("a", more), ("b", fewer)]);
            assert_eq!(two, even, "{width} threads");
        }
    }
    let go = go(true);
    let start = |width| {
        let ready = ["a", "b", "c", "d", "e", "f", "g", "h", "i"].map(|name| new(name, &go));
        split(width, &[], true, ready, |_, _, _| false).len()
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
        let held = held(free).into_iter().map(|held| Held {
            left: Some(Duration::from_secs(1)),
            ..held
        });
        let held: Vec<_> = held.collect();
        split(39, &held, true, ready, |_, _, _| false)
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
            threads: 1,
            left: Some(Duration::from_secs(left)),
            by_test: false,
        };
        let held: Vec<_> = std::iter::repeat_with(one).take(38).collect();
        split(39, &held, true, [sized("last", &go, 10)], |_, _, _| false)
    };
    assert_eq!(start(10), BTreeMap::from([("last", 1)]));
    assert!(start(0).is_empty(), "threads come free at once");
    // Nobody knows how long the others still take, so each counts as much as this one.
    let last = split(
        39,
        &held(&[1; 38]),
        true,
        [sized("last", &go, 10)],
        |_, _, _| false,
    );
    assert_eq!(last, BTreeMap::from([("last", 1)]));
}

/// The spare threads go where they shorten the run: to the leaf that would end last on what it has.
#[test]
fn spare_threads_go_to_the_leaf_that_would_end_last() {
    let (go, jest) = (go(true), suite(SuiteTool::Jest, true));
    let ready = [sized("long", &go, 58), sized("short", &go, 22)];
    let widths = split(8, &[], true, ready, |_, _, _| false);
    assert_eq!(widths, BTreeMap::from([("long", 6), ("short", 2)]));
    // Two tests can use two threads, however long they take.
    let few = Ready {
        cases: NonZeroU32::new(2),
        ..sized("few", &jest, 90)
    };
    let widths = split(8, &[], true, [few, sized("many", &go, 10)], |_, _, _| false);
    assert_eq!(widths, BTreeMap::from([("few", 2), ("many", 6)]));
}

#[test]
fn a_leaf_with_few_tests_passes_the_rest_on() {
    let (jest, go) = (suite(SuiteTool::Jest, true), go(true));
    let ready = [with_tests("a", &jest, 2), new("b", &go)];
    let split = split(8, &held(&[2]), true, ready, |_, _, _| false);
    assert_eq!(split, BTreeMap::from([("a", 2), ("b", 4)]));
}

#[test]
fn a_leaf_that_does_not_fit_holds_back_unproven_work() {
    let ready = [("a", rust(true)), ("b", go(true)), ("c", go(true))];
    let split = widths(6, &[3], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 3)]));
}

/// A leaf whose width is fixed for its whole run never starts below half of what it can use, because
/// it could not take more threads later, and never waits for more than half, because the wait for the
/// rest is unknown. Half bounds the loss at twice the time either way.
#[test]
fn a_leaf_that_cannot_grow_starts_on_half_of_what_it_can_use() {
    for fixed in [go(true), command(true)] {
        let ready = [("a", fixed)];
        assert!(
            widths(8, &[7], true, &ready).is_empty(),
            "one spare thread would fix it at one"
        );
        assert_eq!(widths(8, &[4], true, &ready), BTreeMap::from([("a", 4)]));
        assert_eq!(widths(8, &[1], true, &ready), BTreeMap::from([("a", 7)]));
    }
    assert_eq!(
        widths(8, &[7], true, &[("a", command(false))]),
        BTreeMap::from([("a", 1)]),
        "a command that reads no number uses one"
    );
    let jest = suite(SuiteTool::Jest, true);
    let ready = [with_tests("a", &jest, 3)];
    let three = split(8, &held(&[6]), true, ready, |_, _, _| false);
    assert_eq!(three, BTreeMap::from([("a", 2)]), "half of three is two");
}

#[test]
fn a_serial_run_starts_one_leaf_only_when_none_is_running() {
    let ready = [("a", go(true)), ("b", go(true))];
    assert!(widths(8, &[1], false, &ready).is_empty());
    let split = widths(8, &[], false, &ready);
    assert_eq!(split, BTreeMap::from([("a", 8)]));
}

#[test]
fn commands_fit_a_smaller_lease_and_share_remaining_cpu() {
    let ready = [
        ("a", command(true)),
        ("b", command(true)),
        ("c", command(true)),
    ];
    assert_eq!(
        widths(8, &[], true, &ready[..1]),
        BTreeMap::from([("a", 8)])
    );
    assert_eq!(
        widths(8, &[], true, &ready),
        BTreeMap::from([("a", 4), ("b", 4)]),
        "c waits rather than push a and b below half of what they can use"
    );
    assert_eq!(
        widths(8, &[4], true, &ready[..2]),
        BTreeMap::from([("a", 4)])
    );
}

/// A Rust target's build gets the run's whole width and its cases borrow slots, so it never waits
/// for more than one thread.
#[test]
fn a_rust_target_starts_on_any_free_thread() {
    let ready = [("a", rust(true))];
    assert_eq!(widths(8, &[7], true, &ready), BTreeMap::from([("a", 1)]));
    assert_eq!(widths(8, &[1], true, &ready), BTreeMap::from([("a", 7)]));
}

#[test]
fn backfill_only_the_jobs_expected_to_finish_before_the_next_release() {
    let ready = [
        ("big", go(true)),
        ("late", rust(true)),
        ("quick", rust(true)),
        ("extra", rust(true)),
    ];
    let chosen = split(
        8,
        &held(&[6]),
        true,
        ready.iter().map(|(name, kind)| new(name, kind)),
        |name, lead, _| {
            assert!(lead.is_none() || lead.copied() == Some("quick"));
            matches!(*name, "quick" | "extra")
        },
    );
    assert_eq!(chosen, BTreeMap::from([("quick", 1), ("extra", 1)]));
}

#[test]
fn the_first_job_chosen_in_the_walk_can_close_the_backfill_window() {
    let go = go(true);
    let start = |beside: &'static str| {
        let ready = [
            sized("first", &go, 1),
            sized("wide", &go, 90),
            sized("other", &go, 1),
        ];
        split(8, &held(&[5]), true, ready, |_, lead, times| {
            times == 1 && lead.copied() != Some(beside)
        })
    };
    assert_eq!(start("first"), BTreeMap::from([("first", 3)]));
    let both = BTreeMap::from([("first", 2), ("other", 1)]);
    assert_eq!(start("nobody"), both);
}

/// The processes of a batch share the threads it gets, so it waits like any other command: for half
/// of what it can use, unless it ends before more comes free.
#[test]
fn a_batch_of_copies_waits_for_half_of_its_threads_and_not_for_all() {
    let command = command(true);
    let assign = |used, ends| {
        let jobs = ["a", "b"].map(|name| Ready {
            copies: 3,
            ..new(name, &command)
        });
        split(4, &held(&[used]), true, jobs, |_, _, _| ends)
    };
    assert_eq!(assign(0, false), BTreeMap::from([("a", 2), ("b", 2)]));
    assert_eq!(assign(2, false), BTreeMap::from([("a", 2)]));
    assert!(assign(3, false).is_empty());
    assert_eq!(assign(3, true), BTreeMap::from([("a", 1)]));
}

/// A target's kept servers run before its first case and take no thread, so a Rust leaf that could use
/// more than what is free starts on the one free thread, whatever holds the rest.
#[test]
fn a_rust_leaf_starts_on_the_one_free_thread_beside_others() {
    let widths = widths(7, &[4, 2], true, &[("gateway", rust(true))]);
    assert_eq!(widths, BTreeMap::from([("gateway", 1)]));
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
    SuiteTool::Pytest {
        split,
        database: None,
        workers,
        batch: None,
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
        threads: 0,
        left: left.map(Duration::from_secs),
        by_test: true,
    };
    let start = |ready: Ready<'_, &'static str>, held: &[Held]| {
        split(8, held, true, [ready], |_, _, _| false)["api"]
    };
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
    let started = split(8, &[by_test(Some(60))], true, many, |_, _, _| false);
    assert_eq!(started.len(), 7);
}

fn with_tests<'a>(id: &'static str, kind: &'a RunKind, cases: u32) -> Ready<'a, &'static str> {
    Ready {
        cases: NonZeroU32::new(cases),
        ..new(id, kind)
    }
}

/// A suite starts a process for each thread, so one with three tests takes three of them and leaves
/// the others to its peers. A build in front of the tests can use every thread for one test.
#[test]
fn a_suite_takes_no_more_threads_than_it_has_tests() {
    let jest = suite(SuiteTool::Jest, true);
    let cases = NonZeroU32::new(3);
    assert_eq!(useful_width(&jest, 1, cases), 3);
    assert_eq!(useful_width(&jest, 1, None), u32::MAX);
    assert_eq!(useful_width(&suite(SuiteTool::Jest, false), 1, cases), 1);
    assert_eq!(
        useful_width(&go(true), 1, cases),
        u32::MAX,
        "Go builds first"
    );
    assert_eq!(useful_width(&command(true), 1, cases), u32::MAX);

    let ready = || {
        let few = with_tests("few", &jest, 3);
        let many = with_tests("many", &jest, 900);
        [few, many, with_tests("one", &jest, 1)]
    };
    let split = |active: &[u32]| split(8, &held(active), true, ready(), |_, _, _| false);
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
    let start = |ready: Ready<'_, &'static str>, active: u32, ends: bool| {
        split(8, &held(&[active]), true, [ready], |_, _, times| {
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
    let pool = Ready {
        least: 3,
        ..new("a", &jest)
    };
    assert!(start(pool, 6, true).is_empty(), "fewer than its range");
}

/// Of the leaves chosen beside it, the shortest frees its threads first. Leaves come longest first,
/// so that is the last one.
#[test]
fn a_narrow_start_must_end_before_the_shortest_leaf_beside_it() {
    let jest = suite(SuiteTool::Jest, true);
    let ready = [("long", 6), ("short", 4), ("late", 8)];
    let ready = ready.map(|(name, cases)| with_tests(name, &jest, cases));
    let beside = std::cell::Cell::new(None);
    let split = split(7, &[], true, ready, |id, other, _| {
        assert_eq!(*id, "late");
        beside.set(other.copied());
        false
    });
    assert_eq!(split, BTreeMap::from([("long", 4), ("short", 3)]));
    assert_eq!(beside.get(), Some("short"));
}

/// Nobody tells these tools a number, so there is no width that could stay narrow.
#[test]
fn a_tool_that_takes_no_width_starts_on_any_free_thread() {
    let mode = fastgate_workspace::config::keys::target::UnityMode::Edit;
    for tool in [pytest(false), SuiteTool::Unity { mode }] {
        let one = suite(tool, true);
        assert_eq!(
            widths(8, &[7], true, &[("a", one)]),
            BTreeMap::from([("a", 1)])
        );
    }
    assert!(widths(8, &[7], true, &[("a", suite(pytest(true), true))]).is_empty());
}

/// The copies that a run planned stand above a count of tests that an older run left.
#[test]
fn a_count_of_tests_never_takes_a_thread_that_a_copy_needs() {
    let served = suite(pytest(true), true);
    let ready = Ready {
        least: 4,
        ..with_tests("a", &served, 2)
    };
    let split = split(8, &[], true, [ready], |_, _, _| false);
    assert_eq!(split, BTreeMap::from([("a", 4)]));
}
