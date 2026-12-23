//! One run against another, with the runs like them as the measure.

use super::{all_timed, failed, never_started, older, reused, run, secs, target, timed};
use super::{unmeasured, waited};
use crate::{Did, TwoRuns, Unlike, Verdict, two_runs};
use fastgate_analytics::commands::Command;

/// Two runs that took so long, after some that took `usual`.
fn two(before: u64, after: u64, usual: &[u64]) -> TwoRuns {
    let mut history = all_timed(0, 2, usual);
    history.extend([timed("x", 100, before, 2), timed("y", 101, after, 2)]);
    let [.., x, y] = &history[..] else {
        unreachable!("two were added")
    };
    two_runs(x, y, &history)
}

#[test]
fn two_runs_differ_when_they_are_further_apart_than_the_usual_spread_is_wide() {
    let usual = [50, 55, 60, 65, 70];
    let cases: [(u64, u64, &[u64], Verdict); 6] = [
        (52, 72, &usual, Verdict::NoClearDifference),
        // Both had a bad day.
        (190, 200, &usual, Verdict::NoClearDifference),
        (52, 90, &usual, Verdict::More),
        (90, 52, &usual, Verdict::Less),
        (20, 90, &usual[1..], Verdict::TooFewRuns),
        (90, 90, &usual, Verdict::NoClearDifference),
    ];
    for (before, after, usual, verdict) in cases {
        let found = two(before, after, usual);
        assert_eq!(found.unlike, []);
        let what = format!("{before} against {after}");
        let run = &found.run.time_ms;
        assert_eq!((run.verdict, run.usual.runs), (Some(verdict), usual.len()));
        let target = &found.targets[0].numbers.time_ms;
        assert_eq!(target.verdict, Some(verdict), "{what}");
        assert_eq!(target.before, Some(before as f64 * 1000.0), "{what}");
    }
}

#[test]
fn a_target_that_waited_for_others_in_one_of_two_runs_is_not_slower() {
    let history = all_timed(0, 2, &[50, 55, 60, 65, 70]);
    let before = timed("x", 100, 52, 2);
    let after = |run: Command| {
        let found = two_runs(&before, &run, &history);
        let time = found.targets[0].numbers.time_ms.clone();
        (time.verdict.expect("alike"), time.can_be_waiting)
    };
    let quick = || timed("y", 101, 52, 2);
    let slow = || timed("y", 101, 102, 2);
    assert_eq!(after(slow()), (Verdict::More, false));
    assert_eq!(
        after(waited(quick(), 50, 0)),
        (Verdict::NoClearDifference, false)
    );
    assert_eq!(after(waited(quick(), 0, 50)), (Verdict::More, true));
    assert_eq!(after(older(slow())), (Verdict::More, true));
}

#[test]
fn runs_that_are_not_alike_say_why_and_have_no_verdict_but_their_like_targets_do() {
    let history = all_timed(0, 2, &[50, 55, 60, 65, 70]);
    let mut other = timed("y", 101, 200, 2);
    other.args = Some(vec!["api".into(), "web".into()]);
    other.targets.push(target("web", 15, 95));
    other.reused = vec![reused("mail", "z")];
    let mut first = timed("x", 100, 60, 2);
    first.reused = vec![reused("web", "z")];
    first.targets.push(never_started("mail"));
    let found = two_runs(&first, &other, &history);
    assert_eq!(found.unlike, [Unlike::Words, Unlike::Work]);
    assert_eq!(found.run.time_ms.verdict, None);
    assert_eq!(found.run.time_ms.after, Some(210_000.0));
    assert_eq!(found.targets.len(), 1);
    let api = &found.targets[0].numbers.time_ms;
    assert_eq!(api.verdict, Some(Verdict::More));
    let only: Vec<_> = (found.only_in.iter())
        .map(|only| (only.target.as_str(), only.before, only.after))
        .collect();
    assert_eq!(
        only,
        [
            ("mail", Did::Absent, Did::Reused),
            ("web", Did::Reused, Did::Ran)
        ]
    );
}

#[test]
fn every_way_to_be_unlike_is_named() {
    let same = run("a", 0);
    let why = |change: &dyn Fn(&mut Command)| {
        let mut other = run("b", 1);
        change(&mut other);
        two_runs(&same, &other, &[]).unlike
    };
    assert_eq!(why(&|run| run.project = "bakery".into()), [Unlike::Project]);
    assert_eq!(why(&|run| run.command = "gate".into()), [Unlike::Words]);
    assert_eq!(why(&|run| run.args = None), [Unlike::UnknownWords]);
    assert_eq!(why(&|run| run.exit = 1), [Unlike::Result]);
    assert_eq!(why(&|run| run.targets.clear()), [Unlike::Work]);
}

#[test]
fn a_target_that_was_red_or_ran_some_cases_has_no_verdict() {
    let history = all_timed(0, 2, &[60; 5]);
    let green = timed("x", 100, 60, 2);
    let mut red = failed(timed("y", 101, 10, 2), "login", "boom");
    red.targets[0].status = "failed".into();
    let mut narrowed = timed("z", 102, 10, 2);
    narrowed.filter = Some("login".into());
    for other in [red, narrowed] {
        let found = two_runs(&green, &other, &history);
        let time = &found.targets[0].numbers.time_ms;
        assert_eq!((time.verdict, time.after), (None, Some(10_000.0)));
    }
}

#[test]
fn the_parts_stand_beside_each_other_and_an_unknown_one_is_no_zero() {
    let found = two_runs(&run("a", 0), &unmeasured(run("b", 1)), &[]);
    let stages: Vec<_> = (found.stages.iter())
        .map(|stage| (stage.stage, stage.before_ms, stage.after_ms))
        .collect();
    assert_eq!(stages[0], ("waited", Some(10_000), None));
    assert_eq!(stages[5], ("unknown", None, Some(100_000)));
    let core = &found.run.core_ms;
    assert_eq!(
        (core.before, core.after, core.by),
        (Some(160_000.0), None, None)
    );
    assert_eq!(found.before.cost.core.whole(), Some(secs(160)));
}
