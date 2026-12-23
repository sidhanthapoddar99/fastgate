//! Targets whose times change on a day that is known, because the times are made up.

use super::{failed, older, run, secs, timed, waited};
use crate::{Trend, Verdict, trend};
use fastgate_analytics::commands::Command;
use fastgate_analytics::local_time::Day;

const DAY_MINUTES: i64 = 24 * 60;

/// Nine days without a gap.
fn days() -> Vec<Day> {
    let day = |at: i64| Day {
        name: format!("2026-12-0{}", at + 1),
        from_ms: at * DAY_MINUTES * 60_000,
        until_ms: (at + 1) * DAY_MINUTES * 60_000,
    };
    (0..9).map(day).collect()
}

/// The runs of `api` of one day: how long it took and how many threads it kept busy.
type OfDay<'a> = (&'a [u64], u32);

/// The runs of these days.
fn runs(of_days: &[OfDay<'_>]) -> Vec<Command> {
    let day = |(at, (times, threads)): (i64, &OfDay<'_>)| {
        let run = |(nth, time): (i64, &u64)| {
            timed(
                &format!("{at}-{nth}"),
                at * DAY_MINUTES + nth,
                *time,
                *threads,
            )
        };
        (0..).zip(times.iter()).map(run).collect::<Vec<_>>()
    };
    (0..).zip(of_days).flat_map(day).collect()
}

fn one(runs: &[Command]) -> Trend {
    let runs: Vec<&Command> = runs.iter().collect();
    let mut found = trend(&runs, "api", &days());
    assert_eq!(found.len(), 1);
    found.remove(0)
}

#[test]
fn it_finds_the_day_and_the_version_with_which_a_target_changed() {
    let slow: OfDay<'_> = (&[60, 62, 64], 2);
    let mut made = runs(&[slow, slow, slow, slow, (&[40, 41, 43], 2), (&[39, 42], 2)]);
    for run in &mut made[12..] {
        run.fastgate = "0.7.1".into();
    }
    let found = one(&made);
    let [turn] = &found.time_turns[..] else {
        panic!("it changed once: {:?}", found.time_turns)
    };
    assert_eq!(turn.day, "2026-12-05");
    assert_eq!(turn.versions, ["0.7.1"]);
    assert_eq!(turn.change.verdict, Verdict::Less);
    assert_eq!((turn.change.before.runs, turn.change.after.runs), (12, 5));
    assert_eq!(found.core_turns[0].day, "2026-12-05", "so did its work");
    assert_eq!(found.threads_turns, []);

    let rows: Vec<_> = (found.days.iter())
        .map(|day| (day.day.as_str(), day.runs, day.sides.time_ms.middle))
        .collect();
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0], ("2026-12-01", 3, Some(62_000.0)));
    assert_eq!(rows[5], ("2026-12-06", 2, Some(39_000.0)));
    let versions: Vec<_> = (found.versions.iter())
        .map(|v| (v.fastgate.as_str(), v.runs, v.sides.time_ms.middle))
        .collect();
    assert_eq!(
        versions,
        [("0.7.0", 12, Some(62_000.0)), ("0.7.1", 5, Some(41_000.0))]
    );
}

#[test]
fn of_the_days_that_part_the_runs_the_one_that_parts_them_best_is_named() {
    let (slow, one_slow, fast): (OfDay<'_>, OfDay<'_>, OfDay<'_>) =
        ((&[60, 62, 64], 2), (&[61], 2), (&[40; 6], 2));
    // The one slow run of the third day would be lost among the twelve fast ones after it.
    let found = one(&runs(&[slow, slow, one_slow, fast, fast]));
    assert_eq!(on(&found.time_turns), ["2026-12-04"]);
}

#[test]
fn work_and_scheduling_each_have_their_own_day() {
    let found = one(&runs(&[
        (&[80, 80, 80, 80, 80], 2),
        (&[40, 40, 40, 40, 40], 4),
        (&[20, 20, 20, 20, 20], 4),
    ]));
    assert_eq!(on(&found.threads_turns), ["2026-12-02"], "better spread");
    assert_eq!(on(&found.core_turns), ["2026-12-03"], "less work");
    assert_eq!(on(&found.time_turns), ["2026-12-02", "2026-12-03"]);
}

fn on(turns: &[crate::Turn]) -> Vec<&str> {
    turns.iter().map(|turn| turn.day.as_str()).collect()
}

#[test]
fn a_target_that_got_slower_and_fast_again_has_both_days_each_against_the_days_before_it() {
    let (fast, slow): (OfDay<'_>, OfDay<'_>) = ((&[50, 53, 56], 2), (&[69, 70, 71], 2));
    let found = one(&runs(&[fast, fast, slow, slow, slow, slow, fast, fast]));
    assert_eq!(on(&found.time_turns), ["2026-12-03", "2026-12-07"]);
    let [up, down] = [0, 1].map(|at| &found.time_turns[at].change);
    assert_eq!((up.verdict, down.verdict), (Verdict::More, Verdict::Less));
    assert_eq!((down.before.runs, down.after.runs), (12, 6));
    assert_eq!(down.before.middle, Some(70_000.0));
    // Nine runs in the middle can be chance.
    let short = one(&runs(&[fast, fast, slow, slow, slow, fast, fast]));
    assert_eq!(short.time_turns, []);
}

#[test]
fn times_that_go_up_and_down_and_few_times_have_no_such_day() {
    let up_and_down: OfDay<'_> = (&[40, 90, 60, 55, 70], 2);
    assert_eq!(one(&runs(&[up_and_down; 6])).time_turns, []);
    // Four runs on one side.
    let few = one(&runs(&[
        (&[60, 60], 2),
        (&[60, 60], 2),
        (&[10, 10, 10, 10, 10], 2),
    ]));
    assert_eq!(few.time_turns, []);
    assert_eq!(one(&[run("a", 0)]).time_turns, []);
}

#[test]
fn only_whole_green_times_count_and_run_and_gate_stand_apart() {
    let mut made = [run("a", 0), run("b", 1), run("c", 2), run("d", 3)];
    made[1].filter = Some("login".into());
    made[2] = failed(made[2].clone(), "login", "boom");
    made[2].targets[0].status = "failed".into();
    made[3].command = "gate".into();
    let runs: Vec<&Command> = made.iter().collect();
    let found = trend(&runs, "api", &days());
    let rows: Vec<_> = (found.iter())
        .map(|t| (t.what.command.as_str(), t.runs, t.left_out))
        .collect();
    assert_eq!(rows, [("gate", 1, 0), ("run", 1, 2)]);
    assert_eq!(trend(&runs, "web", &days()), []);
}

#[test]
fn a_target_that_waited_for_others_did_not_change_and_an_older_row_says_that_it_can_have() {
    let quick: OfDay<'_> = (&[40, 41, 43], 2);
    let made = runs(&[quick, quick, quick, quick]);
    let since = |change: fn(Command) -> Command| {
        let (was, is) = made.split_at(6);
        let is = is.iter().cloned().map(change);
        let found = one(&was.iter().cloned().chain(is).collect::<Vec<_>>());
        let last = found.days.last().expect("four days").sides.clone();
        let turns = [found.time_turns, found.threads_turns];
        let turns = turns.map(|turns| {
            let turn = turns.first().map(|turn| &turn.change);
            turn.map(|change| (change.verdict, change.can_be_waiting))
        });
        (turns, last.time_ms.middle, last.waited_ms.middle)
    };
    assert_eq!(
        since(|run| waited(run, 30, 0)),
        ([None, None], Some(41_000.0), Some(30_000.0))
    );
    let slower = [Some((Verdict::More, true)), Some((Verdict::Less, true))];
    // Something else of it can have run beside the wait for the broker.
    assert_eq!(
        since(|run| waited(run, 0, 30)),
        (slower, Some(71_000.0), Some(0.0))
    );
    assert_eq!(
        since(|run| older(waited(run, 30, 0))),
        (slower, Some(71_000.0), None)
    );
    let (surely, ..) = since(|mut run| {
        run.targets[0].wall += secs(30);
        run
    });
    let slower = [Some((Verdict::More, false)), Some((Verdict::Less, false))];
    assert_eq!(surely, slower);
}

#[test]
fn a_target_that_got_faster_can_have_waited_before() {
    let slow: OfDay<'_> = (&[60, 62, 64], 2);
    let mut made = runs(&[slow, slow, (&[40, 41, 43], 2), (&[39, 41, 42], 2)]);
    let faster = |runs: &[Command]| {
        let found = one(runs);
        let turn = found.time_turns.first().expect("it changed").change.clone();
        (turn.verdict, turn.can_be_waiting)
    };
    assert_eq!(faster(&made), (Verdict::Less, false));
    let news = made.split_off(6);
    let before = made.into_iter().map(older);
    let both: Vec<Command> = before.chain(news).collect();
    assert_eq!(faster(&both), (Verdict::Less, true));
}

#[test]
fn a_target_that_was_never_green_has_no_day() {
    let mut red = timed("a", 1, 40, 2);
    red.targets[0].status = "failed".into();
    let found = one(&[red]);
    assert_eq!((found.runs, found.left_out), (0, 1));
    assert_eq!((found.days.len(), found.time_turns.len()), (0, 0));
}
