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
    let at = read::causes::At {
        conn: reader.connection(),
        before_ms: NOW,
        written: u32::MAX,
        without: &[],
    };
    let seen = read::causes::seen(&at, 1).expect("causes");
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

/// A flaky cause: failed `times` times before [`NOON`], each failure with a pass after it.
fn flaky(dir: &Path, times: i64) {
    let mut store = open(dir);
    for n in 0..times {
        keep(
            &mut store,
            &on_t(&format!("fail {n}"), -2 * n - 1, Some("flaky")),
        );
        keep(&mut store, &on_t(&format!("pass {n}"), -2 * n, None));
    }
}

#[test]
fn a_cause_met_a_thousand_times_reads_in_the_steps_of_its_newest_failures() {
    let few = tempfile::tempdir().expect("temp");
    flaky(few.path(), 30);
    let (seen, steps_few) = newest(few.path());
    assert_eq!(
        (seen.commands, seen.places[0].came_back),
        (30, NEWEST_PAIRS)
    );
    let many = tempfile::tempdir().expect("temp");
    flaky(many.path(), 1_000);
    let (seen, steps) = newest(many.path());
    assert_eq!(seen.commands, 1_000, "every command that met it is counted");
    assert_eq!(
        seen.places[0].came_back, NEWEST_PAIRS,
        "of its newest failures"
    );
    assert_eq!(seen.first_commit.as_deref(), Some("fail 999"));
    // Each kept failure is only counted inside the index, in a few steps; a query or a read row
    // per failure costs tens.
    assert!(
        steps < 2 * steps_few + COUNTED * 1_000,
        "{steps} steps for a cause met 1,000 times, {steps_few} for 30"
    );
}

/// The most steps SQLite may take per kept failure of a listed cause: counting it.
const COUNTED: u64 = 20;

/// The pairs of failures whose came-backs a place counts: those among its newest 20.
const NEWEST_PAIRS: u32 = 19;

/// A store the build before wrote is read before this build's first write moves it on, causes
/// and all, and says the same of them after.
#[test]
fn the_causes_of_a_store_the_build_before_wrote_are_read_before_and_after_it_moves_on() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut older = Store::open_at(&path, &MIGRATIONS[..15]).expect("the build before");
    keep(&mut older, &on_t("fail 1", 1, Some("boom")));
    keep(&mut older, &on_t("pass", 2, None));
    keep(&mut older, &on_t("fail 2", 3, Some("boom")));
    drop(older);
    let causes = || {
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let read = read(&reader, NOW, (Listing::all(0), 10)).expect("read");
        read.expect("kept").causes
    };
    let before = causes();
    assert_eq!(before.len(), 1);
    assert_eq!((before[0].commands, before[0].places[0].came_back), (2, 1));
    drop(open(dir.path()));
    assert_eq!(causes(), before);
}

/// A cause's worktrees and commands are counted inside the failures' own index, never by looking
/// up each failure's command.
#[test]
fn a_cause_is_counted_inside_the_index_of_placed_failures() {
    let dir = tempfile::tempdir().expect("temp");
    flaky(dir.path(), 3);
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let sql = read::causes::counted_sql(true);
    let mut plan = reader
        .connection()
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("plan");
    let steps: Vec<String> = plan
        .query_map(
            rusqlite::params![None::<String>, None::<String>, None::<i64>],
            |row| row.get(3),
        )
        .expect("steps")
        .collect::<Result<_, _>>()
        .expect("steps");
    assert!(
        steps
            .iter()
            .any(|s| s.contains("COVERING INDEX command_failure_by_place")),
        "{steps:?}"
    );
    assert!(
        steps.iter().all(|s| !s.contains("command_run")),
        "{steps:?}"
    );
}

/// The versions and runs of a cause come from its stored failures.
#[test]
fn a_cause_names_the_first_and_the_last_run_that_met_it_and_their_versions() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let met = |id: &str, minute, fastgate: &str| Command {
        fastgate: fastgate.into(),
        ..on_t(id, minute, Some("boom"))
    };
    let (first, last) = (met("one", 1, "1.0.0"), met("three", 3, "2.0.0"));
    keep(&mut store, &first);
    keep(&mut store, &met("two", 2, "1.1.0"));
    keep(&mut store, &last);
    let shown = |by: &ShownBy| (by.command.clone(), by.fastgate.clone(), by.short_id.clone());
    let named = |of: &Command, id: &str| (id.into(), of.fastgate.clone(), Some(of.made_short_id()));
    let (seen, _) = newest(dir.path());
    assert_eq!(seen.first.as_ref().map(shown), Some(named(&first, "one")));
    assert_eq!(shown(&seen.last), named(&last, "three"));

    let drop = "DELETE FROM command_run WHERE id = 'one'";
    store.batch(|tx| tx.execute(drop, [])).expect("dropped");
    let (seen, _) = newest(dir.path());
    assert_eq!(seen.first, None, "a later run is not the first one");
}
