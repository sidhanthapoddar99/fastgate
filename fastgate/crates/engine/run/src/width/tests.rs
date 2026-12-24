use super::{Ready, leaf_width, split, useful_width, width_beside};
use fastgate_workspace::config::keys::target::RunIgnored;
use fastgate_workspace::config::{
    GoTest, RunKind, RustBuild, RustTargets, RustTest, Suite, SuiteTool,
};
use std::collections::BTreeMap;
use std::num::NonZeroU32;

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
        active,
        parallel,
        ready.iter().map(|(name, kind)| known(name, kind)),
        |_, _, _| false,
    )
}

/// A ready leaf of which nothing is known.
fn known<'a>(id: &'static str, kind: &'a RunKind) -> Ready<'a, &'static str> {
    Ready {
        id,
        kind,
        share: None,
        cases: None,
        copies: 1,
        least: 1,
    }
}

/// As [`known`], with a measured share and a fixed number of copies.
fn sharing<'a>(
    (id, kind, share, copies): (&'static str, &'a RunKind, Option<NonZeroU32>, u32),
) -> Ready<'a, &'static str> {
    Ready {
        share,
        copies,
        ..known(id, kind)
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
/// more. A command need not say that it does. One of pytest's processes only waits for the others.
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
        (suite(pytest(false), true), u32::MAX, 2),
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
    assert_eq!(split, BTreeMap::from([("a", 6), ("b", 1), ("c", 1)]));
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

/// A tool that reads its width once is never started on the one thread that others leave.
#[test]
fn leaves_that_cannot_grow_start_on_half_the_lease_each_and_the_rest_wait() {
    let ready = [("a", go(true)), ("b", go(true)), ("c", go(true))];
    let split = widths(8, &[], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 4), ("b", 4)]));
    let split = widths(8, &[2], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 6)]));
}

#[test]
fn a_leaf_with_few_tests_passes_the_rest_on() {
    let (jest, go) = (suite(SuiteTool::Jest, true), go(true));
    let ready = [with_tests("a", &jest, 2), known("b", &go)];
    let split = split(8, &[2], true, ready, |_, _, _| false);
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
    let three = split(8, &[6], true, [with_tests("a", &jest, 3)], |_, _, _| false);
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
        &[6],
        true,
        ready.iter().map(|(name, kind)| known(name, kind)),
        |name, lead, _| {
            assert!(lead.is_none() || lead.copied() == Some("quick"));
            matches!(*name, "quick" | "extra")
        },
    );
    assert_eq!(chosen, BTreeMap::from([("quick", 1), ("extra", 1)]));
}

#[test]
fn the_first_job_chosen_in_the_walk_can_close_the_backfill_window() {
    let ready = [
        ("unknown", go(true)),
        ("wide", go(true)),
        ("other", go(true)),
    ];
    let chosen = split(
        8,
        &[2],
        true,
        ready.iter().map(|(name, kind)| known(name, kind)),
        |_, lead, _| lead.copied() != Some("unknown"),
    );
    assert_eq!(chosen, BTreeMap::from([("unknown", 6)]));
}

#[test]
fn a_service_uses_measured_cores_beside_a_compiler_and_can_use_the_lease_alone() {
    let service = rust(true);
    let compiler = rust(true);
    let jobs = [
        ("db", &service, NonZeroU32::new(2), 1),
        ("build", &compiler, None, 1),
    ];
    let assign = |count| {
        split(
            8,
            &[],
            true,
            jobs.into_iter().take(count).map(sharing),
            |_, _, _| false,
        )
    };
    assert_eq!(assign(2), BTreeMap::from([("db", 2), ("build", 6)]));
    assert_eq!(assign(1), BTreeMap::from([("db", 8)]));
}

#[test]
fn spare_cores_return_to_service_clients_within_their_tests_and_the_live_grant() {
    let jest = suite(SuiteTool::Jest, true);
    let ready = || {
        let share = NonZeroU32::new(1);
        let db = Ready {
            share,
            ..with_tests("db", &jest, 3)
        };
        [db, with_tests("tool", &jest, 3)]
    };
    let assign = |used| split(8, &[used], true, ready(), |_, _, _| false);
    assert_eq!(
        assign(4),
        BTreeMap::from([("db", 2), ("tool", 2)]),
        "a fixed client never starts below half of what it can use"
    );
    assert_eq!(assign(0), BTreeMap::from([("db", 3), ("tool", 3)]));
}

/// A suite that cannot grow once it starts, such as pytest with xdist, ran on one thread, so its
/// recorded share is one core. That record must not hold its next grant at one, or every later run
/// would start it there again.
#[test]
fn a_share_recorded_on_one_thread_does_not_hold_a_fixed_suite_there() {
    let api = go(true);
    let build = rust(true);
    let ready = [
        ("build", &build, None, 1),
        ("api", &api, NonZeroU32::new(1), 1),
    ];
    let assign = |used| split(8, &[used], true, ready.map(sharing), |_, _, _| false);
    assert_eq!(assign(0), BTreeMap::from([("build", 4), ("api", 4)]));
    assert_eq!(
        assign(7),
        BTreeMap::from([("build", 1)]),
        "the suite waits for half of what it can use"
    );
}

/// The processes of a batch share the threads it gets, so it waits like any other command: for half
/// of what it can use, unless it ends before more comes free. A small measured share changes nothing.
#[test]
fn a_batch_of_copies_waits_for_half_of_its_threads_and_not_for_all() {
    let command = command(true);
    let jobs = [
        ("a", &command, NonZeroU32::new(1), 3),
        ("b", &command, None, 3),
    ];
    let assign = |used, ends| split(4, &[used], true, jobs.map(sharing), |_, _, _| ends);
    assert_eq!(assign(0, false), BTreeMap::from([("a", 2), ("b", 2)]));
    assert_eq!(assign(2, false), BTreeMap::from([("a", 2)]));
    assert!(assign(3, false).is_empty());
    assert_eq!(assign(3, true), BTreeMap::from([("a", 1)]));
}

/// A target's kept servers run before its first case and take no thread, so a Rust leaf that could use
/// more than what is free starts on the one free thread, whatever holds the rest.
#[test]
fn a_rust_leaf_without_a_share_starts_on_the_one_free_thread() {
    let ready = [("gateway", rust(true), None, 1)];
    let ready = ready
        .iter()
        .map(|(name, kind, share, copies)| sharing((*name, kind, *share, *copies)));
    let widths = split(7, &[4, 2], true, ready, |_, _, _| false);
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
    SuiteTool::Pytest {
        split,
        database: None,
        batch: None,
    }
}

fn with_tests<'a>(id: &'static str, kind: &'a RunKind, cases: u32) -> Ready<'a, &'static str> {
    Ready {
        cases: NonZeroU32::new(cases),
        ..known(id, kind)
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
    let split = |active: &[u32]| split(8, active, true, ready(), |_, _, _| false);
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
    let (jest, sized) = (suite(SuiteTool::Jest, true), command(true));
    let asked = std::cell::RefCell::new(Vec::new());
    let start = |ready: Ready<'_, &'static str>, active: u32, ends: bool| {
        split(8, &[active], true, [ready], |_, _, times| {
            asked.borrow_mut().push(times);
            ends
        })
    };
    assert!(start(known("a", &jest), 5, false).is_empty());
    let narrow = BTreeMap::from([("a", 3)]);
    assert_eq!(start(known("a", &jest), 5, true), narrow);
    assert_eq!(start(known("a", &sized), 5, true), narrow);
    // On three threads, what eight did at once takes three rounds.
    assert_eq!(asked.take(), [3, 3, 3]);
    let tested = with_tests("a", &jest, 5);
    assert_eq!(start(tested, 6, true), BTreeMap::from([("a", 2)]));
    assert_eq!(asked.take(), [3], "five tests on two threads");
    assert_eq!(start(known("a", &jest), 4, true).len(), 1);
    assert!(asked.take().is_empty(), "half of the lease needs no reason");
    let pool = Ready {
        least: 3,
        ..known("a", &jest)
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
    let split = split(6, &[], true, ready, |id, other, _| {
        assert_eq!(*id, "late");
        beside.set(other.copied());
        false
    });
    assert_eq!(split, BTreeMap::from([("long", 4), ("short", 2)]));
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
