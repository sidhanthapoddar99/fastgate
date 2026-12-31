//! Every estimate on a fake clock: each moment is the origin plus a fixed offset.

use super::*;
use crate::frame::events::seen::LongTest;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn planned(name: &str, median: Option<u64>, cases: Option<usize>) -> Planned {
    Planned {
        name: name.into(),
        filter: None,
        median: median.map(secs),
        cases,
        needs: Vec::new(),
    }
}

#[test]
fn with_no_history_every_estimate_is_unknown_never_zero() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("a", None, None)]);
    assert_eq!(model.left(at(0)), None);
    model.start("a", at(1));
    for n in 0..5 {
        model.case("a", false, at(2 + n));
    }
    assert_eq!(model.left(at(8)), None, "no expected count gives no rate");
    let snap = model.snapshot(at(8));
    assert_eq!((snap.left_ms, snap.cases.expected), (None, None));
    assert_eq!(snap.cases.done, 5);
}

/// The usual time less the time spent, from before the start to the end, whatever its tests do.
#[test]
fn a_run_with_a_usual_time_counts_down_from_it() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("a", Some(60), Some(10))]);
    assert_eq!(model.left(at(0)), Some(secs(60)), "queued: all of it");
    model.start("a", at(0));
    assert_eq!(model.left(at(20)), Some(secs(40)), "building");
    // Five tests in 8 s: at this pace the rest would take 10 s.
    for n in 0..5 {
        model.case("a", n == 3, at(20 + 2 * n));
    }
    assert_eq!(model.left(at(28)), Some(secs(32)));
    let snap = model.snapshot(at(28));
    assert_eq!((snap.cases.done, snap.cases.failed), (5, 1));
    assert_eq!(snap.targets[0].state, State::Running);
    let left = (28..60).map(|n| model.left(at(n)).expect("a time"));
    assert!(left.is_sorted_by(|a, b| a > b), "it only goes down");
    model.end("a", State::Failed, at(38));
    assert_eq!(model.left(at(38)), Some(Duration::ZERO), "ended: none left");
}

/// The pace of the tests that ended says nothing about the one that hangs.
#[test]
fn one_hanging_test_at_the_end_is_an_unknown_time_and_no_number_that_creeps() {
    let origin = Instant::now();
    let at = |ms| origin + Duration::from_millis(ms);
    let mut model = Model::new(origin, vec![planned("a", Some(10), Some(1_000))]);
    model.start("a", at(0));
    for n in 0..999 {
        model.case("a", false, at(1_000 + n));
    }
    assert_eq!(
        model.left(at(4_000)),
        Some(secs(6)),
        "its usual time is not over"
    );
    for ms in [10_000, 11_000, 60_000, 600_000] {
        assert_eq!(model.left(at(ms)), None, "{ms}");
        assert_eq!(model.snapshot(at(ms)).targets[0].left_ms, None, "{ms}");
    }
}

#[test]
fn a_run_past_its_usual_time_says_unknown_while_its_tests_go_on() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("a", Some(30), Some(4))]);
    model.start("a", at(0));
    assert_eq!(model.left(at(29)), Some(secs(1)));
    assert_eq!(model.left(at(30)), None, "never 0");
    for (done, now) in [46, 50, 52, 54].into_iter().enumerate() {
        model.case("a", false, at(now));
        assert_eq!(model.left(at(now)), None, "{done}");
    }
}

#[test]
fn the_run_takes_its_slowest_lane_and_a_lane_that_ends_early_drops_out() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let lanes = vec![planned("a", Some(10), None), planned("b", Some(30), None)];
    let mut model = Model::new(origin, lanes.clone());
    model.start("a", at(0));
    model.start("b", at(0));
    assert_eq!(
        model.left(at(5)),
        Some(secs(25)),
        "the slowest lane, not the sum"
    );
    model.end("b", State::Passed, at(6));
    assert_eq!(
        model.left(at(6)),
        Some(secs(4)),
        "the early end leaves the other lane"
    );

    let mut serial = Model::new(origin, lanes);
    serial.serial();
    serial.start("a", at(0));
    assert_eq!(
        serial.left(at(5)),
        Some(secs(35)),
        "one lane adds its targets"
    );
    serial.end("a", State::Passed, at(6));
    assert_eq!(serial.left(at(6)), Some(secs(30)));
}

#[test]
fn one_unknown_lane_makes_the_run_unknown() {
    let origin = Instant::now();
    let model = Model::new(
        origin,
        vec![planned("a", Some(10), None), planned("b", None, None)],
    );
    assert_eq!(model.left(origin), None);
    assert_eq!(model.snapshot(origin).targets[0].left_ms, Some(10_000));
}

#[test]
fn a_queue_wait_counts_down_and_ends_when_the_run_starts() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("a", Some(10), Some(2))]);
    let wait = |start_ms| QueueWait {
        service_bytes: 0,
        place: 2,
        waiting: 3,
        threads: 4,
        memory: 6 << 30,
        why: "it needs 4 threads; 0 are free".into(),
        start_ms,
        holders: Vec::new(),
    };
    model.waiting(Some(wait(Some(35_000))), at(0));
    assert_eq!(model.queue_left(at(5)), Some(secs(30)));
    assert_eq!(
        model.finish_in(at(5)),
        Some(secs(40)),
        "the wait, then the work"
    );
    assert_eq!(
        model.queue_left(at(40)),
        None,
        "a passed estimate is unknown"
    );
    model.waiting(Some(wait(None)), at(41));
    assert_eq!(model.finish_in(at(41)), None);
    model.start("a", at(42));
    assert!(model.wait().is_none(), "a started run no longer waits");
    assert_eq!(model.finish_in(at(42)), Some(secs(10)));
}

/// What a live view reads of each target, in Unix milliseconds.
#[test]
fn the_targets_are_shown_with_their_states_and_their_moments() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let plan = [("a", Some(60)), ("b", None), ("c", None)];
    let plan = plan.map(|(name, median)| planned(name, median, Some(10)));
    let mut model = Model::new(origin, plan.into());
    assert!(model.start("a", at(1)), "it left the queue");
    assert!(model.case("a", false, at(2)), "its first test ended");
    assert!(
        !model.case("a", false, at(3)),
        "the second changes no state, so nothing is written for it"
    );
    assert!(model.end("b", State::Passed, at(4)), "a reused pass");
    let shown = model.shown((at(5), 1_000_000)).targets;
    let said: Vec<_> = shown
        .iter()
        .map(|t| (t.name.as_str(), t.state, t.started_ms, t.usual_ms))
        .collect();
    assert_eq!(
        said,
        [
            ("a", State::Running, Some(996_000), Some(60_000)),
            ("b", State::Passed, None, None),
            ("c", State::Queued, None, None),
        ]
    );
    assert_eq!(shown[1].ended_ms, Some(999_000));
    assert_eq!(shown[0].tests, Some(10));
}

#[test]
fn a_step_is_shown_with_its_targets_and_ends_with_the_last_that_needs_it() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let needing = |name: &str, needs: &[&str]| Planned {
        needs: needs.iter().map(|need| (*need).to_owned()).collect(),
        ..planned(name, None, None)
    };
    let plan = vec![
        needing("api", &["gen", "seed"]),
        needing("web", &["gen", "assets"]),
        needing("docs", &[]),
    ];
    let mut model = Model::new(origin, plan);
    let shown = |model: &Model, n| {
        let steps = model.shown((at(n), n * 1_000)).steps.into_iter();
        let shown = steps.map(|s| format!("{} {} {:?}", s.name, s.state.name(), s.ended_ms));
        shown.collect::<Vec<_>>()
    };
    assert_eq!(
        shown(&model, 0),
        ["gen queued None", "seed queued None", "assets queued None"]
    );
    assert!(model.step("gen", None, at(1)));
    assert!(
        !model.step("gen", None, at(1)),
        "a second worker runs it too"
    );
    assert!(
        !model.step("gen", Some(true), at(2)),
        "one of them still runs it"
    );
    assert!(model.step("gen", Some(true), at(3)));
    assert!(model.step("seed", None, at(3)));
    assert!(model.step("seed", Some(false), at(4)));
    assert!(!model.step("another run's", None, at(4)));
    model.end("api", State::NotRun, at(5));
    let now = ["gen passed Some(3000)", "seed failed Some(4000)"];
    let left = |assets: &str| [now[0], now[1], assets].map(str::to_owned);
    assert_eq!(shown(&model, 5), left("assets queued None"));
    // A stored pass answered it, so nobody runs its step any more.
    model.end("web", State::Passed, at(6));
    assert_eq!(shown(&model, 6), left("assets not run None"));
    let doing = model.shown((at(6), 6_000));
    assert_eq!(doing.steps[0].started_ms, Some(1_000));
    assert_eq!(doing.targets[1].needs, ["gen", "assets"]);
}

#[test]
fn a_step_is_red_from_its_first_failure_on_though_other_targets_still_run_it() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let needing = |name: &str| Planned {
        needs: vec!["gen".into()],
        ..planned(name, None, None)
    };
    let mut model = Model::new(origin, vec![needing("api"), needing("web")]);
    let shown = |model: &Model, n| {
        let step = model.shown((at(n), n * 1_000)).steps.remove(0);
        (step.state.name(), step.ended_ms)
    };
    assert!(model.step("gen", None, at(1)));
    assert!(!model.step("gen", None, at(1)));
    assert!(
        model.step("gen", Some(false), at(2)),
        "the first one failed"
    );
    model.end("api", State::NotRun, at(2));
    assert_eq!(shown(&model, 3), ("failed", Some(2_000)));
    assert!(!model.step("gen", Some(true), at(4)), "it stays red");
    assert_eq!(shown(&model, 5), ("failed", Some(2_000)));
}

/// Tells `model` of the tests of `target` that run at `now`: their names, how many seconds they
/// have run, and what is usual for them in milliseconds.
fn runs(
    model: &mut Model,
    target: (&str, Option<&str>),
    tests: &[(&str, u64, Option<u64>)],
    now: Instant,
) {
    let tests = tests.iter().map(|(test, ran, usual_ms)| LongTest {
        test: (*test).into(),
        ran_ms: ran * 1_000,
        usual_ms: *usual_ms,
        cap_ms: 900_000,
    });
    model.tests(target, tests.collect(), now);
}

fn said(late: &[(String, Vec<Late>)], at_ms: u64) -> Vec<String> {
    let late = late
        .iter()
        .flat_map(|(name, late)| late.iter().map(move |l| (name, l)));
    late.map(|(name, late)| late.said(name, at_ms, fastgate_base::format::duration))
        .collect()
}

#[test]
fn a_test_far_over_its_usual_time_is_named_until_it_ends() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("web", Some(50), Some(13))]);
    model.start("web", at(0));
    let tests = [
        ("hangs", 2, Some(400)),
        ("slow", 2, Some(60_000)),
        ("new", 2, None),
    ];
    runs(&mut model, ("web", None), &tests, at(4));
    assert!(model.late(at(12)).is_empty(), "ten seconds are nothing");
    let late = model.late(at(13));
    assert_eq!(
        said(&late, 125_000),
        ["web: hangs has run 2m03s, usually within 400ms"]
    );
    assert_eq!(model.late(at(14)), late, "its start stays the same number");

    // The last of its tests: the target is late by itself, and its test says why.
    runs(
        &mut model,
        ("web", None),
        &[("hangs", 118, Some(400))],
        at(120),
    );
    let late = model.late(at(120));
    assert_eq!(
        said(&late, 125_000),
        ["web: hangs has run 2m03s, usually within 400ms"]
    );

    runs(&mut model, ("web", None), &[], at(121));
    for _ in 0..11 {
        model.case("web", false, at(121));
    }
    let whole = "web has run 2m05s, usually 50s, and 2 of its tests are not back";
    assert_eq!(said(&model.late(at(121)), 125_000), [whole]);
    model.end("web", State::Passed, at(122));
    assert!(model.late(at(500)).is_empty());
}

#[test]
fn a_target_that_waits_for_room_is_not_late_and_a_part_keeps_its_own_tests() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("web", Some(5), None)]);
    model.start("web", at(0));
    model.waits("web", "memory is low");
    assert!(model.late(at(100)).is_empty());
    let hangs = |model: &mut Model, part, name| {
        runs(
            model,
            ("web", Some(part)),
            &[(name, 50, Some(400))],
            at(100),
        );
    };
    hangs(&mut model, "ui", "a");
    hangs(&mut model, "api", "b");
    runs(&mut model, ("web", Some("ui")), &[], at(101));
    let late = model.late(at(101));
    let names: Vec<_> = late[0].1.iter().map(|late| late.test.as_deref()).collect();
    assert_eq!(names, [Some("api::b")]);
}

#[test]
fn a_stopped_run_names_the_tests_that_ran_and_else_the_target() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let plan = ["web", "api", "done", "queued"].map(|name| planned(name, Some(50), Some(14)));
    let mut model = Model::new(origin, plan.into());
    for target in ["web", "api", "done"] {
        model.start(target, at(0));
    }
    model.end("done", State::Passed, at(1));
    runs(&mut model, ("web", None), &[("hangs", 2, Some(400))], at(3));
    assert_eq!(
        model.still_running(at(9)),
        [
            "ran until the stop: api, for 9.0s, usually 50s, and 14 of its tests are not back",
            "ran until the stop: web: hangs, for 8.0s, usually within 400ms",
        ]
    );
}

/// The queue's readers get a unit with its rung, and a stop names it by both.
#[test]
fn a_unit_of_a_gate_is_shown_with_its_rung_and_named_when_it_is_stopped() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("web", Some(60), Some(10))]);
    model.unit("typecheck", "web");
    model.start("web", at(1));
    let shown = model.shown((at(5), 5_000)).targets;
    let of = |t: &progress::Target| (t.label(), t.state, t.started_ms);
    let shown: Vec<_> = shown.iter().map(of).collect();
    let unit = ("typecheck web".to_owned(), State::Running, Some(1_000));
    assert_eq!(shown, [("web".to_owned(), State::Queued, None), unit]);
    assert_eq!(model.left(at(5)), None, "nobody knows how long it takes");
    let ran = model.still_running(at(5));
    assert!(
        ran[0].starts_with("ran until the stop: typecheck web, for 4"),
        "{ran:?}"
    );
    assert_eq!(ran.len(), 1);
    model.end("web", State::Passed, at(6));
    assert_eq!(model.left(at(6)), Some(secs(60)));
}

/// The last round of a gate starts a target again whose first result was taken back.
#[test]
fn a_target_that_starts_again_counts_from_there() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("a", Some(60), Some(10))]);
    model.start("a", at(0));
    model.case("a", true, at(3));
    model.end("a", State::NotRun, at(5));
    model.start("a", at(20));
    let again = &model.snapshot(at(30)).targets[0];
    assert_eq!(
        (again.state, again.done, again.failed),
        (State::Building, 0, 0)
    );
    assert_eq!((again.spent_ms, again.left_ms), (10_000, Some(50_000)));
}
