//! Every estimate on a fake clock: each moment is the origin plus a fixed offset.

use super::*;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn planned(name: &str, median: Option<u64>, cases: Option<usize>) -> Planned {
    Planned {
        name: name.into(),
        filter: None,
        median: median.map(secs),
        cases,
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

#[test]
fn with_history_the_median_less_the_time_spent_then_the_measured_rate() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("a", Some(60), Some(10))]);
    assert_eq!(
        model.left(at(0)),
        Some(secs(60)),
        "queued: its whole median"
    );
    model.start("a", at(0));
    assert_eq!(
        model.left(at(20)),
        Some(secs(40)),
        "building: median less spent"
    );
    model.case("a", false, at(20));
    assert_eq!(
        model.left(at(21)),
        Some(secs(39)),
        "one case gives no rate yet"
    );
    for n in 1..5 {
        model.case("a", n == 3, at(20 + 2 * n));
    }
    // Five cases ended: four more took 8 s, 2 s each, and five are left.
    assert_eq!(model.left(at(28)), Some(secs(10)));
    let snap = model.snapshot(at(28));
    assert_eq!((snap.cases.done, snap.cases.failed), (5, 1));
    assert_eq!(snap.targets[0].state, State::Running);
    model.end("a", State::Failed, at(38));
    assert_eq!(
        model.left(at(38)),
        Some(Duration::ZERO),
        "an ended target has none left"
    );
}

#[test]
fn a_run_slower_than_its_median_says_unknown_until_its_cases_give_a_rate() {
    let origin = Instant::now();
    let at = |n| origin + secs(n);
    let mut model = Model::new(origin, vec![planned("a", Some(30), Some(4))]);
    model.start("a", at(0));
    assert_eq!(model.left(at(29)), Some(secs(1)));
    assert_eq!(model.left(at(30)), None, "past its median: never 0");
    assert_eq!(model.left(at(45)), None);
    model.case("a", false, at(46));
    model.case("a", false, at(50));
    assert_eq!(model.left(at(50)), Some(secs(8)), "two left at 4 s each");
    model.case("a", false, at(52));
    model.case("a", false, at(54));
    assert_eq!(
        model.left(at(55)),
        None,
        "past its expected count, the rate says nothing about the end"
    );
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
    let shown = model.shown((at(5), 1_000_000));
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
