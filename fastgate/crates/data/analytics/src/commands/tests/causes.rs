//! The causes read does the work of the causes it lists, never of every cause the store keeps.

use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A command at `minute` that passes `t` or fails it with `line`.
fn on_t(id: &str, minute: i64, failed: Option<&str>) -> Command {
    let mut c = command(id, NOON + minute * 60_000);
    c.commit = Some(id.to_owned());
    c.targets = vec![TargetCost {
        status: if failed.is_some() { "failed" } else { "passed" }.into(),
        ..cost("t", Ok(5))
    }];
    if let Some(line) = failed {
        c.exit = 1;
        c.failures = vec![Failed {
            cause: Cause {
                target: "t".into(),
                location: None,
                lines: vec![line.into()],
            },
            case_id: "x".into(),
            status: "failed".into(),
            why: None,
            same_cause: 0,
            same_cases: Vec::new(),
            rerun: None,
            log: None,
        }];
    }
    c
}

/// The newest cause and how many steps SQLite took to read it.
fn newest(dir: &Path) -> (Seen, u64) {
    let mut reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let steps = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&steps);
    reader
        .connection_mut()
        .progress_handler(
            10,
            Some(move || {
                counted.fetch_add(10, Ordering::Relaxed);
                false
            }),
        )
        .expect("count");
    let seen = read::causes::seen(reader.connection(), 1, NOW).expect("causes");
    let seen = seen.into_iter().next().expect("a cause");
    (seen, steps.load(Ordering::Relaxed))
}

/// Fails, passes and fails again 50 minutes after [`NOON`].
fn newest_cause(store: &mut Store) {
    keep(store, &on_t("new 1", 50, Some("new boom")));
    keep(store, &on_t("new 2", 51, None));
    keep(store, &on_t("new 3", 52, Some("new boom")));
}

#[test]
fn the_newest_cause_reads_in_the_same_steps_however_much_older_history_is_kept() {
    let alone = tempfile::tempdir().expect("temp");
    newest_cause(&mut open(alone.path()));
    let (want, few) = newest(alone.path());
    let behind = tempfile::tempdir().expect("temp");
    let mut store = open(behind.path());
    for n in 0..1_500 {
        let line = if n % 2 == 0 { Some("old boom") } else { None };
        keep(&mut store, &on_t(&format!("old {n}"), -n, line));
    }
    newest_cause(&mut store);
    let (seen, steps) = newest(behind.path());
    assert_eq!(
        (&seen.key, seen.commands, seen.places[0].came_back),
        (&want.key, 2, 1)
    );
    assert_eq!(
        seen.places[0].passed.as_ref().map(|p| p.at_ms),
        Some(NOON + 51 * 60_000)
    );
    assert!(
        steps < 2 * few,
        "{steps} steps behind 1,500 older commands, {few} alone"
    );
}

/// The newest pass of the same work can come before the cause was first met.
#[test]
fn a_pass_before_the_first_failure_is_still_the_newest_pass_of_that_work() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    keep(&mut store, &on_t("passed", 0, None));
    for n in 1..30 {
        keep(
            &mut store,
            &on_t(&format!("other {n}"), n, Some("other boom")),
        );
    }
    keep(&mut store, &on_t("new 1", 50, Some("new boom")));
    keep(&mut store, &on_t("new 2", 51, Some("new boom")));
    let (seen, _) = newest(dir.path());
    assert_eq!(seen.cause.lines, ["new boom"]);
    let passed = seen.places[0].passed.as_ref().expect("a pass");
    assert_eq!(
        (passed.at_ms, passed.commit.as_deref()),
        (NOON, Some("passed"))
    );
    assert_eq!((seen.commands, seen.places[0].came_back), (2, 0));
}
