//! A small grant while other threads stood idle, as recorded by the queue.

use super::{Command, held, run};
use crate::{Finding, Next, Sure, for_improve};
use fastgate_base::widths::{Cores, FewThreads, Saw};

fn finding(runs: &[&Command]) -> Option<Finding> {
    for_improve(runs, &[])
        .first
        .into_iter()
        .find(|f| serde_json::to_value(f.rule).expect("a rule has a name") == "few_threads")
}

fn beside(granted: f64, busy: f64) -> Saw {
    Saw {
        granted: Cores::of(granted),
        busy: Some(Cores::of(busy)),
        starting: Some(Cores::of(0.0)),
        others: Some(Cores::of(1.0)),
    }
}

#[test]
fn improve_names_a_long_narrow_lint_even_when_later_changes_did_not_fit() {
    let mut lint = run("lint", 0);
    lint.targets[0].kind = "lint".into();
    lint.targets[0].cpu = Err("old version".into());
    let mut widths = held(&[(10, 4), (15, 1), (85, 4), (86, 16)]);
    widths.entries[2].queue_saw = Some(beside(5.0, 4.0));
    widths.left_out = 7;
    lint.widths = Some(widths);
    let found = finding(&[&lint]).expect("the first 70 seconds are known");
    assert_eq!(found.next, Next::Run("short-lint".into()));
    assert_eq!((found.time_ms, found.sure), (70_000, Sure::AtMost));
    assert!(found.title.contains("1 thread"), "{}", found.title);
    assert!(found.message.contains("gave back 3"), "{}", found.message);
    assert!(found.message.contains("5 cores"), "{}", found.message);
}

#[test]
fn improve_reports_a_growing_grant_with_idle_peers_and_separates_service_memory() {
    let mut db = run("db", 0);
    let mut widths = held(&[(10, 6), (80, 7)]);
    for w in &mut widths.entries {
        let runner = u64::from(w.threads) * (4 << 30);
        w.runner_memory_bytes = Some(runner);
        w.service_memory_bytes = Some(7 << 30);
        w.memory_bytes = runner + (7 << 30);
    }
    widths.entries[0].queue_saw = Some(Saw {
        starting: Some(Cores::of(3.0)),
        others: Some(Cores::of(1.51)),
        ..beside(18.0, 3.11)
    });
    db.widths = Some(widths);
    let found = finding(&[&db]).expect("the next thread came with 4 GiB");
    assert_eq!(found.next, Next::Run("short-db".into()));
    assert!(found.message.contains("4.0 GiB"), "{}", found.message);
    assert!(found.message.contains("18 threads"), "{}", found.message);
    assert!(found.message.contains("4.6 cores"), "{}", found.message);
}

#[test]
fn improve_knows_when_only_the_memory_count_kept_tests_waiting() {
    let mut test = run("test", 0);
    let widths = test.widths.as_mut().expect("record");
    widths.few_threads.push(FewThreads {
        from_ms: 20_000,
        until_ms: 80_000,
        threads: 4,
        most: 24,
        idle: Cores::of(18.0),
        free_bytes: 32 << 30,
        test_bytes: 1 << 30,
    });
    let found = finding(&[&test]).expect("waiting work, free cores and memory");
    assert_eq!(found.time_ms, 60_000);
    for words in ["memory", "18 idle", "32.0 GiB"] {
        assert!(found.message.contains(words), "{}", found.message);
    }
}

#[test]
fn unknown_busy_or_short_intervals_do_not_show_idle_threads() {
    let found = |until, saw| {
        let mut test = run("test", 0);
        let mut widths = held(&[(10, 4), (15, 1), (until, 16)]);
        widths.entries[2].queue_saw = saw;
        test.widths = Some(widths);
        finding(&[&test])
    };
    let quiet = beside(5.0, 4.0);
    assert_eq!(found(85, None), None);
    assert_eq!(
        found(
            85,
            Some(Saw {
                busy: None,
                ..quiet
            })
        ),
        None
    );
    assert_eq!(found(85, Some(beside(15.0, 14.0))), None);
    let starting = Saw {
        starting: Some(Cores::of(14.0)),
        ..beside(15.0, 1.0)
    };
    assert_eq!(found(85, Some(starting)), None);
    assert_eq!(found(74, Some(quiet)), None);
}
