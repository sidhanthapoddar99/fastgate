//! The same tests with two versions of fastgate: when the newer one is slower, and what only looks
//! like it.

use super::{held, run, secs, timed};
use crate::{OfFastgate, SlowerUpdate, slower_since_update};
use fastgate_analytics::commands::Command;
use fastgate_base::widths::{Cores, Saw};

const OLD: &str = "0.10.13";
const NEW: &str = "0.11.0";

/// What a run looked like to the queue as it got its threads: what other runs held and what other
/// programs kept busy.
fn beside(mut run: Command, others: (f64, f64)) -> Command {
    let widths = run.widths.as_mut().expect("widths");
    widths.entries[0].queue_saw = Some(Saw {
        granted: Cores::of(others.0),
        busy: None,
        starting: None,
        others: Some(Cores::of(others.1)),
    });
    run
}

/// Runs of one version, newest first. Each target took so long, of which it built 20 s.
fn runs(fastgate: &str, from: i64, times: &[u64]) -> Vec<Command> {
    let run = |(minute, time): (i64, &u64)| {
        let run = timed(&format!("{fastgate}-{minute}"), minute, *time, 2);
        let fastgate = fastgate.into();
        beside(Command { fastgate, ..run }, (0.0, 0.5))
    };
    let mut runs: Vec<_> = (from..).zip(times).map(run).collect();
    runs.reverse();
    runs
}

/// The newest run first: three of the newer version whose tests take 50 s, and five of the older one
/// whose tests take 22 s.
fn slower() -> Vec<Command> {
    let mut all = runs(NEW, 100, &[69, 71, 70]);
    all.extend(runs(OLD, 0, &[40, 41, 42, 43, 44]));
    all
}

/// Gives the runs of the older version these times.
fn before(all: &mut Vec<Command>, times: &[u64]) {
    all.truncate(3);
    all.extend(runs(OLD, 0, times));
}

fn told(runs: &[Command]) -> Option<SlowerUpdate> {
    let (now, earlier) = runs.split_first()?;
    slower_since_update(now, earlier)
}

#[test]
fn the_same_tests_that_take_much_longer_with_a_newer_fastgate_are_told_with_both_medians() {
    let of = |fastgate: &str, runs, tests, whole| OfFastgate {
        fastgate: fastgate.into(),
        runs,
        tests: secs(tests),
        whole: secs(whole),
        threads: 4.0,
    };
    let expected = SlowerUpdate {
        before: of(OLD, 5, 22, 52),
        now: of(NEW, 3, 50, 80),
    };
    assert_eq!(told(&slower()), Some(expected));
}

#[test]
fn a_run_with_another_reason_for_its_time_is_not_slower_by_the_update() {
    type Change = fn(&mut Vec<Command>);
    let changed = |change: Change| {
        let mut runs = slower();
        change(&mut runs);
        told(&runs)
    };
    let cases: [(&str, Change); 13] = [
        ("four runs of the version before", |all| {
            all.pop();
        }),
        ("two runs of this version", |all| {
            all.remove(1);
        }),
        ("an older version than before", |all| {
            all[3..]
                .iter_mut()
                .for_each(|run| run.fastgate = "0.11.1".into());
        }),
        ("the runs of two older versions", |all| {
            all[3].fastgate = "0.10.12".into();
        }),
        ("another run beside it", |all| {
            all[0] = beside(all[0].clone(), (1.0, 0.0));
        }),
        ("another run beside one before", |all| {
            all[2] = beside(all[2].clone(), (1.0, 0.0));
        }),
        ("other programs", |all| {
            all[1] = beside(all[1].clone(), (0.0, 1.0));
        }),
        ("fewer threads", |all| {
            for run in &mut all[..3] {
                let fewer = Command {
                    widths: Some(held(&[(10, 3)])),
                    ..run.clone()
                };
                *run = beside(fewer, (0.0, 0.0));
            }
        }),
        ("other words", |all| {
            all[0].args = Some(vec!["--all".into()]);
        }),
        ("nine seconds longer", |all| {
            before(all, &[61, 61, 61, 61, 61]);
        }),
        ("not half as long again", |all| {
            before(all, &[56, 56, 56, 56, 56]);
        }),
        ("some runs before were as slow", |all| {
            before(all, &[40, 41, 42, 80, 81]);
        }),
        ("only its build got slower", |all| {
            for run in &mut all[..3] {
                let phases = run.targets[0].phases.as_mut().expect("phases");
                (phases.build, phases.test) = (Some(secs(48)), Some(secs(22)));
            }
        }),
    ];
    assert!(changed(|_| ()).is_some());
    for (why, change) in cases {
        assert_eq!(changed(change), None, "{why}");
    }
}

/// Another target of the same run can end later because this one began earlier. Only a run that takes
/// longer as a whole is slower.
#[test]
fn a_target_that_takes_longer_in_a_run_that_does_not_is_no_slower_update() {
    let mut runs = slower();
    runs.iter_mut().for_each(|run| run.whole = secs(200));
    assert_eq!(told(&runs), None);
    // A run that does not say what it waited proves nothing either.
    let mut runs = slower();
    runs[1].parts = Err("the stages were left out".into());
    assert_eq!(told(&runs), None);
    assert_eq!(told(&[run("one", 0)]), None);
}
