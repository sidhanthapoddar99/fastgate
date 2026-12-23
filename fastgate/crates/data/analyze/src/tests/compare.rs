//! Two sets of runs whose difference is known, because they are made up.

use super::unmeasured;
use super::{all_timed, failed, never_started, older, reused, run, secs, target, timed};
use crate::{Change, Comparison, Counts, Side, Verdict, compare};
use fastgate_analytics::commands::Command;

fn against(before: &[Command], after: &[Command]) -> Comparison {
    let [before, after] = [before, after].map(|runs| runs.iter().collect::<Vec<_>>());
    compare(&before, &after, None, 10)
}

/// The change of the time of `api`, which is the one target.
fn time(before: &[u64], after: &[u64]) -> Change {
    let found = against(&all_timed(0, 2, before), &all_timed(100, 2, after));
    assert_eq!(found.targets.pairs_in_all, 1);
    found.targets.pairs[0].changes.time_ms.clone()
}

#[test]
fn a_difference_is_clear_when_each_middle_lies_outside_the_usual_spread_of_the_other_side() {
    let cases: [(&str, &[u64], &[u64], Verdict); 8] = [
        (
            "far apart",
            &[60, 61, 62, 63, 64],
            &[40, 41, 42, 43, 44],
            Verdict::Less,
        ),
        (
            "the other way",
            &[40, 41, 42, 43, 44],
            &[60, 61, 62, 63, 64],
            Verdict::More,
        ),
        (
            "the ends overlap and the middles do not",
            &[50, 58, 60, 61, 62],
            &[40, 41, 42, 43, 55],
            Verdict::Less,
        ),
        (
            "one middle lies in the other spread",
            &[40, 58, 60, 61, 62],
            &[41, 42, 43, 44, 45],
            Verdict::NoClearDifference,
        ),
        (
            "the same runs",
            &[60, 61, 62, 63, 64],
            &[60, 61, 62, 63, 64],
            Verdict::NoClearDifference,
        ),
        (
            "always the same time",
            &[60, 60, 60, 60, 60],
            &[60, 60, 60, 60, 60],
            Verdict::NoClearDifference,
        ),
        (
            "four runs, however far apart",
            &[600, 601, 602, 603, 604],
            &[40, 41, 42, 43],
            Verdict::TooFewRuns,
        ),
        (
            "of ten runs the slowest and the fastest do not count",
            &[1, 60, 60, 60, 60, 60, 60, 60, 60, 900],
            &[1, 40, 40, 40, 40, 40, 40, 40, 40, 900],
            Verdict::Less,
        ),
    ];
    for (what, before, after, verdict) in cases {
        assert_eq!(time(before, after).verdict, verdict, "{what}");
    }
}

#[test]
fn the_runs_and_the_spread_stand_beside_a_difference_and_a_lacking_number_is_no_zero() {
    let change = time(&[64, 60, 62, 61, 63], &[31, 32, 31, 30, 33]);
    let side = |middle: f64, low: f64, high: f64| Side {
        runs: 5,
        unknown: 0,
        middle: Some(middle),
        low: Some(low),
        high: Some(high),
    };
    assert_eq!(change.before, side(62_000.0, 60_000.0, 64_000.0));
    assert_eq!(change.after, side(31_000.0, 30_000.0, 33_000.0));
    assert_eq!(change.by, Some(-0.5));

    let before = all_timed(0, 2, &[60; 5]);
    let mut after = all_timed(100, 2, &[40; 5]);
    after[4].targets[0].cpu = Err("not measured".into());
    let found = &against(&before, &after).targets.pairs[0].changes;
    assert_eq!(found.time_ms.verdict, Verdict::Less);
    let core = &found.core_ms;
    assert_eq!((core.after.runs, core.after.unknown), (4, 1));
    assert_eq!(core.after.middle, Some(80_000.0));
    assert_eq!(core.verdict, Verdict::TooFewRuns, "four runs know it");
    let nobody = against(&before, &after.map_all(unmeasured));
    let core = &nobody.targets.pairs[0].changes.core_ms;
    assert_eq!((core.after.middle, core.by), (None, None));
}

trait MapAll {
    fn map_all(self, change: fn(Command) -> Command) -> Vec<Command>;
}

impl MapAll for Vec<Command> {
    fn map_all(self, change: fn(Command) -> Command) -> Vec<Command> {
        self.into_iter().map(change).collect()
    }
}

#[test]
fn less_work_and_better_scheduling_are_two_answers() {
    let before = all_timed(0, 4, &[60; 5]);
    let verdicts = |after: &[Command]| {
        let found = against(&before, after);
        // The whole run and its one target say the same.
        let of = |c: &crate::Changes| {
            [&c.time_ms, &c.core_ms, &c.threads_used].map(|change| change.verdict)
        };
        assert_eq!(
            of(&found.commands.pairs[0].changes)[..2],
            of(&found.targets.pairs[0].changes)[..2]
        );
        of(&found.targets.pairs[0].changes)
    };
    let less_work = all_timed(100, 4, &[30; 5]);
    assert_eq!(
        verdicts(&less_work),
        [Verdict::Less, Verdict::Less, Verdict::NoClearDifference]
    );
    let better_spread = all_timed(100, 8, &[30; 5]);
    assert_eq!(
        verdicts(&better_spread),
        [Verdict::Less, Verdict::NoClearDifference, Verdict::More]
    );
    let more_work_hidden_by_more_threads = all_timed(100, 8, &[60; 5]);
    assert_eq!(
        verdicts(&more_work_hidden_by_more_threads),
        [Verdict::NoClearDifference, Verdict::More, Verdict::More]
    );
}

#[test]
fn a_run_is_held_against_one_with_the_same_words_and_the_same_work_alone() {
    let before = [run("a", 0)];
    let change = |change: &dyn Fn(&mut Command)| {
        let mut other = run("b", 1);
        change(&mut other);
        against(&before, &[other]).commands
    };
    let same = change(&|_| {});
    assert_eq!((same.after.compared, same.after.alone), (1, 0));
    assert_eq!(same.pairs[0].what.args, ["api"]);
    type Unlike<'a> = (&'a str, &'a dyn Fn(&mut Command));
    let unlike: [Unlike<'_>; 5] = [
        ("words", &|run| {
            run.args = Some(vec!["api".into(), "--no-cache".into()]);
        }),
        ("command", &|run| run.command = "gate".into()),
        ("project", &|run| run.project = "bakery".into()),
        ("targets", &|run| run.targets.push(target("web", 15, 95))),
        ("a reused pass", &|run| {
            run.reused = vec![reused("web", "z")]
        }),
    ];
    for (what, unlike) in unlike {
        let found = change(unlike);
        assert_eq!((found.pairs_in_all, found.after.alone), (0, 1), "{what}");
        assert_eq!(
            (found.before.alone, found.before.compared),
            (1, 0),
            "{what}"
        );
        // Both are named.
        let alone: Vec<_> = found.alone.iter().map(|a| (a.before, a.after)).collect();
        assert_eq!((alone.len(), found.alone_in_all), (2, 2), "{what}");
        assert!(alone.contains(&(1, 0)) && alone.contains(&(0, 1)), "{what}");
    }
}

#[test]
fn what_is_not_compared_is_counted_by_its_reason() {
    let mut words = run("c", 2);
    words.args = None;
    let mut narrowed = run("d", 3);
    narrowed.filter = Some("login".into());
    let mut red = failed(run("e", 4), "login", "boom");
    red.targets[0].status = "failed".into();
    red.targets.push(never_started("web"));
    let found = against(&[run("a", 0)], &[run("b", 1), words, narrowed, red]);
    let commands = found.commands.after;
    assert_eq!((commands.runs, commands.compared), (4, 2));
    assert_eq!((commands.not_green, commands.unknown_words), (1, 1));
    let targets = found.targets.after;
    assert_eq!((targets.runs, targets.compared), (4, 2));
    assert_eq!((targets.not_green, targets.narrowed), (1, 1));
    for taken in [commands, targets] {
        let parts = taken.compared + taken.alone + taken.not_green + taken.narrowed;
        assert_eq!(parts + taken.unknown_words, taken.runs, "{taken:?}");
    }
}

#[test]
fn a_target_is_compared_whatever_ran_beside_it_and_not_across_gate_and_run() {
    let with_web = |mut run: Command| {
        run.targets.push(target("web", 15, 95));
        run.args = Some(vec!["api".into(), "web".into()]);
        run
    };
    let before = all_timed(0, 2, &[60; 5]);
    let after = all_timed(100, 2, &[40; 5]).map_all(with_web);
    let found = against(&before, &after);
    assert_eq!(found.commands.pairs_in_all, 0);
    assert_eq!(found.targets.pairs[0].what.target, "api");
    assert_eq!(
        found.targets.pairs[0].changes.time_ms.verdict,
        Verdict::Less
    );
    assert_eq!(found.targets.alone[0].what.target, "web");

    let gate = after.map_all(|mut run| {
        run.command = "gate".into();
        run
    });
    assert_eq!(against(&before, &gate).targets.pairs_in_all, 0);
}

#[test]
fn the_largest_clear_change_comes_first_and_the_list_has_an_end() {
    let named = |name: &str, from: i64, times: &[u64]| {
        let mut runs = all_timed(from, 2, times);
        for run in &mut runs {
            run.targets[0].target = name.into();
            run.args = Some(vec![name.into()]);
        }
        runs
    };
    let before = [
        named("small", 0, &[10; 5]),
        named("large", 10, &[100; 5]),
        named("rare", 20, &[900; 2]),
        named("same", 30, &[500; 9]),
    ];
    let after = [
        named("small", 100, &[9; 20]),
        named("large", 200, &[130; 5]),
        named("rare", 300, &[1; 2]),
        named("same", 400, &[500; 9]),
    ];
    let (before, after) = (before.concat(), after.concat());
    let found = against(&before, &after).targets;
    let names: Vec<&str> = found.pairs.iter().map(|p| p.what.target.as_str()).collect();
    assert_eq!(names, ["large", "small", "same", "rare"]);
    let counts = Counts {
        less: 1,
        more: 1,
        no_clear_difference: 1,
        too_few_runs: 1,
        can_be_waiting: 0,
    };
    assert_eq!(found.time, counts);
    // 5 times 30 s more and 20 times 1 s less.
    assert_eq!(found.clear_time_ms, 130_000.0);
    assert_eq!(found.clear_core_ms, 260_000.0);

    let [before, after] = [&before, &after].map(|runs| runs.iter().collect::<Vec<_>>());
    let short = compare(&before, &after, None, 1).targets;
    assert_eq!((short.pairs.len(), short.pairs_in_all), (1, 4));
    assert_eq!(short.time, counts, "every pair counts, listed or not");
    let one = compare(&before, &after, Some("small"), 10).targets;
    assert_eq!((one.pairs_in_all, one.after.runs), (1, 20));
}

#[test]
fn a_pair_says_how_many_cases_each_side_judged() {
    let cases = |passed: u32, mut run: Command| {
        run.targets[0].cases.as_mut().expect("counted").passed = passed;
        run
    };
    let mut uncounted = timed("9", 9, 60, 2);
    uncounted.targets[0].cases = None;
    let before = [cases(7, timed("1", 1, 60, 2)), uncounted.clone()];
    let after = [cases(900, timed("2", 2, 60, 2))];
    let pair = &against(&before, &after).targets.pairs[0];
    assert_eq!((pair.before.cases, pair.after.cases), (Some(7), Some(900)));
    let nobody = &against(&[uncounted], &after).targets.pairs[0];
    assert_eq!(nobody.before.cases, None);
}

#[test]
fn the_wait_in_line_is_not_in_the_time_of_a_run() {
    let before = all_timed(0, 2, &[60; 5]);
    let mut after = all_timed(100, 2, &[60; 5]);
    for run in &mut after {
        run.whole += secs(500);
        run.parts.as_mut().expect("it says").waited += secs(500);
    }
    let found = against(&before, &after).commands;
    let time = &found.pairs[0].changes.time_ms;
    assert_eq!(time.verdict, Verdict::NoClearDifference);
    assert_eq!(time.after.middle, Some(70_000.0));
}

#[test]
fn a_clear_difference_that_can_be_a_wait_is_counted_as_one() {
    let quick = all_timed(0, 2, &[40, 41, 42, 43, 44]);
    let slow = all_timed(100, 2, &[60, 61, 62, 63, 64]);
    let old = |runs: &[Command]| runs.iter().cloned().map(older).collect::<Vec<_>>();
    let counted = |before: &[Command], after: &[Command]| {
        let time = against(before, after).targets.time;
        (time.less, time.more, time.can_be_waiting)
    };
    assert_eq!(counted(&quick, &slow), (0, 1, 0));
    assert_eq!(counted(&quick, &old(&slow)), (0, 1, 1));
    // The quicker side waited too, or did not: the other one was slower for itself.
    assert_eq!(counted(&old(&quick), &slow), (0, 1, 0));
    assert_eq!(counted(&old(&slow), &quick), (1, 0, 1));
}
