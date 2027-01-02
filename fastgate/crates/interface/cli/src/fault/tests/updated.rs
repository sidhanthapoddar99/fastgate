//! Tests that got slower with an update, by the kept runs of a home.

use super::super::{Found, Kind, slower_with_update};
use super::{GIB, PRIVATE, TestHome, names_nothing, saw, widths};
use crate::runview::costs::sample_command;
use fastgate_analytics::Store;
use fastgate_analytics::commands::{Command, Ended, Proof, Records, record_ended};
use fastgate_store::Home;
use std::time::Duration;

const STARTED_MS: i64 = 1_798_797_600_000;

/// A green run of `fastgate` that was alone and whose one check tested for `secs` of `secs` + 30.
fn run(fastgate: &str, at: i64, secs: u64) -> Command {
    let mut run = sample_command((secs + 30) * 1000);
    (run.id, run.short_id) = (format!("run-{at}"), None);
    run.started_ms = STARTED_MS + at * 1000;
    run.fastgate = fastgate.into();
    run.args = Some(vec!["--no-cache".into()]);
    run.worktree = PRIVATE[2].into();
    run.grant_threads = Some(4);
    run.widths = Some(widths(&[("started", 0, GIB, saw(0.0, 0.5))]));
    let target = &mut run.targets[0];
    target.target = format!("{}.{}", PRIVATE[1], PRIVATE[0]);
    target.phases.as_mut().expect("phases").test = Some(Duration::from_secs(secs));
    run
}

/// What the check of `run` worked on.
fn proofs(run: &Command, work: i64) -> Vec<Proof> {
    vec![Proof {
        kind: Proof::TEST.into(),
        target: run.targets[0].target.clone(),
        work: Some(work),
        evidence: Some(9),
        checked: Some(Proof::STORED.into()),
        ..Proof::default()
    }]
}

/// The fault of a new run with 0.11.0 after two others with it and `before` runs with 0.10.13, all on
/// the work 1. The new one is as `change` makes it, and does the work that this says.
fn after(before: i64, change: impl FnOnce(&mut Command) -> i64) -> Option<Found> {
    let test_home = TestHome::new();
    let home = Home::fixture(test_home.path());
    let mut store = Store::open(&home).expect("a store");
    let old = (0..before).map(|at| run("0.10.13", at, 20));
    for run in old.chain([10, 11].map(|at| run("0.11.0", at, 50))) {
        let records = Records {
            proofs: proofs(&run, 1),
            ..Records::default()
        };
        let ended = Ended {
            command: Some(&run),
            records: Some(&records),
            ..Ended::default()
        };
        record_ended(&mut store, ended).expect("kept");
    }
    let mut now = run("0.11.0", 20, 50);
    let work = change(&mut now);
    slower_with_update(&now, &proofs(&now, work), &home)
}

#[test]
fn the_same_tests_that_take_much_longer_with_an_update_are_a_fault_with_both_medians() {
    let found = after(5, |_| 1).expect("a fault");
    names_nothing(&found);
    assert_eq!(found.kind, Kind::SlowerWithUpdate);
    let title = "The tests of a check took 50s with fastgate 0.11.0 and 20s with 0.10.13 on the \
                 same files";
    assert_eq!(found.title, title);
    let end = "As a whole, the middle of 5 runs with 0.10.13 took 50s on 4.0 threads and the middle \
               of 3 runs with 0.11.0 took 1m20s on 4.0 threads.";
    assert!(found.happened.ends_with(end), "{}", found.happened);
}

#[test]
fn a_changed_project_or_too_few_runs_or_a_short_run_is_no_slower_update() {
    assert_eq!(after(4, |_| 1), None, "four runs of the version before");
    assert_eq!(after(0, |_| 1), None, "no version before");
    assert_eq!(after(5, |_| 2), None, "the project changed");
    let red = |run: &mut Command| {
        run.exit = 1;
        1
    };
    assert_eq!(after(5, red), None, "it was red");
    let short = |run: &mut Command| {
        run.whole = Duration::from_secs(30);
        1
    };
    assert_eq!(after(5, short), None, "a short run reads no history");
    let busy = |run: &mut Command| {
        run.widths = Some(widths(&[("started", 0, GIB, saw(0.0, 1.0))]));
        1
    };
    assert_eq!(after(5, busy), None, "other programs were busy");
}
