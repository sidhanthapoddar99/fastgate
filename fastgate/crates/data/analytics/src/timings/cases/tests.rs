//! A store shared by older builds and this one: what each reads of the other's runs, how the older
//! rows are packed, and that no statement of a run walks the rows of every case.

use super::convert::pack_some;
use crate::store::{CASE_SETS_SCHEMA, MIGRATIONS, Migration};
use crate::timings::read::tests::{case, run, target};
use crate::timings::{
    CaseHistory, CaseRow, CaseStats, KnownFailures, RecentRun, RunRow, all_case_stats,
    all_target_stats, case_history, case_stats, last_case_count, longest_case, native_p95,
    recent_runs_known, record, target_stats,
};
use crate::{Reader, Store};
use rusqlite::params;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The steps of the newest build that wrote a row per case.
fn older_steps() -> &'static [Migration] {
    let steps = usize::try_from(CASE_SETS_SCHEMA).expect("small") - 1;
    &MIGRATIONS[..steps]
}

struct Place {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        Self { _dir: dir, path }
    }

    fn store(&self) -> Store {
        Store::open_at(&self.path, MIGRATIONS).expect("this build's store")
    }

    fn reader(&self) -> Reader {
        Reader::open(&self.path, MIGRATIONS).expect("reader")
    }

    fn count(&self, what: &str) -> i64 {
        self.reader()
            .connection()
            .query_row(&format!("SELECT count(*) FROM {what}"), [], |r| r.get(0))
            .expect("count")
    }
}

/// What an older build does with one run: a row per case, then its own prune to `keep` runs.
fn record_as_older(path: &Path, row: &RunRow, cases: &[CaseRow], keep: usize) {
    let mut store = Store::open_at(path, older_steps()).expect("the older build opens the store");
    store
        .batch(|tx| {
            tx.execute(
                "INSERT INTO run (id, project, started_ms, worktree, width, over_full, fast_gate, filter)
                 VALUES (?1, ?2, ?3, ?4, 1, 0, 'older', ?5)",
                params![row.id, row.project, row.started_ms, row.worktree, row.filter],
            )?;
            tx.execute(
                "INSERT INTO target_run (run_id, target, status, wall_ns) VALUES (?1, 't', 'passed', 9)",
                [&row.id],
            )?;
            for c in cases {
                tx.execute(
                    "INSERT INTO keyed_case_run (run_id, target, whole, case_key, case_id, attempt,
                       status, duration_ns, cpu_ns, peak_bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        row.id,
                        c.target,
                        c.whole,
                        c.case_key,
                        c.case_id,
                        c.attempt,
                        c.status,
                        c.duration.map(crate::timings::nanos),
                        c.cpu.map(crate::timings::nanos),
                        c.peak_bytes.map(crate::timings::clamp),
                    ],
                )?;
            }
            for table in ["keyed_case_run", "target_run"] {
                tx.execute(
                    &format!(
                        "DELETE FROM {table} WHERE target = 't' AND run_id NOT IN (
                           SELECT id FROM run ORDER BY started_ms DESC LIMIT ?1)"
                    ),
                    [i64::try_from(keep).expect("small")],
                )?;
            }
            tx.execute(
                "DELETE FROM run WHERE id NOT IN (SELECT run_id FROM target_run)",
                [],
            )
        })
        .expect("the older build writes");
}

/// The cases of run `n`: a retried one, one that fails now and then, a whole command, one that
/// changes the name it shows, and one that only this run has.
fn cases_of(n: u64) -> Vec<CaseRow> {
    let failed = |row: CaseRow| CaseRow {
        status: "failed".into(),
        ..row
    };
    let mut renamed = case("renamed", 3 + n);
    renamed.case_id = format!("shown as {}", n / 2);
    let mut flaky = case("flaky", 20 + n);
    if n.is_multiple_of(2) {
        flaky = failed(flaky);
    }
    vec![
        failed(case("retried", 5)),
        CaseRow {
            attempt: 2,
            cpu: Some(Duration::from_millis(4)),
            peak_bytes: Some(n << 20),
            ..case("retried", 50 + n)
        },
        flaky,
        CaseRow {
            whole: true,
            duration: None,
            status: "unjudged".into(),
            ..case("renamed", 0)
        },
        renamed,
        case(&format!("only in {n}"), 1_000 - n),
    ]
}

fn run_of(n: u64) -> RunRow {
    let mut row = run(&format!("r{n}"), i64::try_from(n).expect("small"));
    if n.is_multiple_of(3) {
        row.worktree = "/other".into();
    }
    row
}

/// Everything a page, a command or a run reads of the cases.
#[derive(Debug, PartialEq)]
struct Seen {
    stats: Vec<CaseStats>,
    history: Vec<(String, String, bool, Option<f64>)>,
    count: Option<usize>,
    longest: Option<Duration>,
    recent: Vec<RecentRun>,
}

fn seen(reader: &Reader) -> Seen {
    let history = case_history(reader, "p", "t", "/w").expect("history");
    let flat = |c: CaseHistory| {
        let p95 = c.passing.map(|s| s.p95_ms);
        (c.case_key, c.case_id, c.last_failed, p95)
    };
    Seen {
        stats: case_stats(reader, "p", None).expect("stats"),
        history: history.into_iter().map(flat).collect(),
        count: last_case_count(reader, "p", "t").expect("count"),
        longest: longest_case(reader, "p", "t").expect("longest"),
        recent: recent_runs_known(reader, 100, &mut Default::default()).expect("recent"),
    }
}

#[test]
fn an_older_store_reads_the_same_before_during_and_after_its_rows_are_packed() {
    let place = Place::new();
    for n in 0..6 {
        record_as_older(&place.path, &run_of(n), &cases_of(n), 50);
    }
    let before = seen(&Reader::open(&place.path, MIGRATIONS).expect("not upgraded yet"));
    assert_eq!(before.count, Some(5), "the second attempt is no case");
    assert_eq!(before.longest, Some(Duration::from_millis(995)));
    let mut store = place.store();
    for left in (0..6).rev() {
        assert_eq!(seen(&place.reader()), before, "with {left} runs to pack");
        store.batch(|tx| pack_some(tx, 1)).expect("pack one run");
        assert_eq!(place.count("case_set"), 5 - left + 1);
    }
    assert_eq!(place.count("keyed_case_run"), 36, "its rows stay for now");
    // One pass to the end of the rows, and one that began at the top and finds nothing to pack.
    for _ in 0..2 {
        store.batch(|tx| pack_some(tx, 1_000)).expect("look again");
    }
    assert_eq!(place.count("keyed_case_run"), 0);
    assert_eq!(seen(&place.reader()), before);
}

#[test]
fn runs_of_an_older_build_and_of_this_one_are_one_history_and_either_prunes_both() {
    let mixed = Place::new();
    let plain = Place::new();
    for n in 0..12 {
        if n % 4 < 2 {
            record_as_older(&mixed.path, &run_of(n), &cases_of(n), 5);
        } else {
            let mut ended = target(1);
            ended.wall = Duration::from_nanos(9);
            record(&mut mixed.store(), &run_of(n), &[ended], &cases_of(n), 5)
                .expect("this build writes");
        }
        record_as_older(&plain.path, &run_of(n), &cases_of(n), 5);
        let (mut mixed, plain) = (seen(&mixed.reader()), seen(&plain.reader()));
        for (a, b) in mixed.recent.iter_mut().zip(&plain.recent) {
            a.fastgate.clone_from(&b.fastgate);
        }
        assert_eq!(mixed, plain, "after run {n}");
    }
    assert_eq!(mixed.count("run"), 5);
    let packed = mixed.count("case_set");
    assert!(packed <= 5, "{packed} packed runs for 5 kept ones");
}

#[test]
fn an_older_build_still_opens_reads_and_writes_the_store() {
    let place = Place::new();
    record(
        &mut place.store(),
        &run("new", 1),
        &[target(1)],
        &cases_of(1),
        5,
    )
    .expect("new");
    record_as_older(&place.path, &run("old", 2), &cases_of(2), 5);
    let reader = Reader::open(&place.path, older_steps()).expect("the older build reads");
    let found = reader.schema();
    let newest = MIGRATIONS.last().expect("a step").version;
    assert_eq!((found.written, found.oldest), (newest, 4));
    let stats = target_stats(&reader, "p", "t").expect("stats");
    assert_eq!(stats.map(|s| s.runs), Some(2), "it counts both runs");
}

#[test]
fn names_that_no_kept_run_uses_are_dropped_once_they_are_many() {
    let place = Place::new();
    let mut store = place.store();
    for n in 0..8 {
        let cases: Vec<CaseRow> = (0..100).map(|i| case(&format!("{n}-{i}"), 1)).collect();
        record(&mut store, &run_of(n), &[target(1)], &cases, 2).expect("record");
        let names = place.count("case_name");
        assert!(names <= 2 * 100 + 256 + 100, "{names} names");
    }
    let stats = case_stats(&place.reader(), "p", None).expect("stats");
    assert_eq!(
        stats.len(),
        200,
        "each case of the two kept runs has its name"
    );
    assert!(stats.iter().all(|c| c.case_id.starts_with(['6', '7'])));
}

#[test]
fn a_damaged_value_is_an_error_and_never_another_history() {
    let place = Place::new();
    let mut store = place.store();
    record(&mut store, &run_of(0), &[target(1)], &cases_of(0), 5).expect("record");
    for damage in [
        "UPDATE case_set SET packed = substr(packed, 1, length(packed) - 1)",
        "UPDATE case_set SET packed = x'01630101'",
    ] {
        store.batch(|tx| tx.execute(damage, [])).expect("damage");
        let error = case_stats(&place.reader(), "p", None).expect_err("unreadable");
        assert_eq!(error.code.id, "FG5010");
        assert!(error.cause.contains("`t` in run `r0`"), "{}", error.cause);
    }
}

#[test]
fn one_attempt_given_twice_keeps_nothing_of_the_run() {
    let place = Place::new();
    let twice = [case("a", 1), case("a", 2)];
    record(&mut place.store(), &run_of(0), &[target(1)], &twice, 5).expect_err("refused");
    assert_eq!(place.count("run"), 0);
}

type Sent = Arc<Mutex<Vec<String>>>;

/// Keeps the text of every statement that starts on the connection.
fn listen(conn: &mut rusqlite::Connection) -> Sent {
    let sent = Sent::default();
    let log = Arc::clone(&sent);
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(move |event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(statement, _) = event {
                log.lock().expect("log").push(statement.sql().into_owned());
            }
        }),
    )
    .expect("trace");
    sent
}

/// The steps of SQLite's plan for `sql` that walk one of the tables with a row or more per case or
/// run and target. Asking for the first row in an index's order is no walk.
fn walks(conn: &rusqlite::Connection, sql: &str) -> Vec<String> {
    if sql.trim_end().ends_with("LIMIT 1") && !sql.contains("WHERE") {
        return Vec::new();
    }
    conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .and_then(|mut plan| {
            // A plan needs no values for the statement's parameters.
            let steps = plan.raw_query().mapped(|row| row.get::<_, String>(3));
            steps.collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_else(|e| panic!("{e}: {sql}"))
        .into_iter()
        .filter(|step| {
            let tables = [
                "k",
                "s",
                "case_run",
                "keyed_case_run",
                "case_set",
                "case_name",
            ];
            let scanned = step.strip_prefix("SCAN ").and_then(|s| s.split(' ').next());
            scanned.is_some_and(|table| tables.contains(&table))
        })
        .collect()
}

#[test]
fn no_statement_of_a_run_walks_the_rows_of_every_case() {
    let place = Place::new();
    record_as_older(&place.path, &run_of(0), &cases_of(0), 5);
    record(
        &mut place.store(),
        &run_of(1),
        &[target(1)],
        &cases_of(1),
        5,
    )
    .expect("record");
    record_as_older(&place.path, &run_of(2), &cases_of(2), 5);

    let mut reader = place.reader();
    let before = listen(reader.connection_mut());
    target_stats(&reader, "p", "t").expect("stats");
    seen(&reader);
    let mut store = place.store();
    let after = listen(store.connection_mut());
    record(&mut store, &run_of(3), &[target(1)], &cases_of(3), 2).expect("record");

    let sent = [before, after].map(|sent| sent.lock().expect("log").clone());
    let asks = |sql: &&String| {
        let verb = sql.split_whitespace().next().unwrap_or_default();
        ["SELECT", "WITH", "INSERT", "DELETE", "UPDATE"].contains(&verb)
    };
    let sent: std::collections::BTreeSet<String> =
        sent.iter().flatten().filter(asks).cloned().collect();
    assert!(sent.len() > 20, "{sent:#?}");
    let reader = place.reader();
    let walked: Vec<_> = sent
        .iter()
        .map(|sql| (walks(reader.connection(), sql), sql))
        .filter(|(walks, _)| !walks.is_empty())
        .collect();
    assert!(walked.is_empty(), "{walked:#?}");
}

#[test]
fn a_run_that_is_pruned_while_another_reads_never_breaks_the_read() {
    let place = Place::new();
    let names: Vec<String> = (0..200).map(|n| format!("case {n}")).collect();
    let cases: Vec<CaseRow> = names.iter().map(|id| case(id, 5)).collect();
    let write = |store: &mut Store, at: i64| {
        let row = run(&format!("r{at:06}"), at);
        record(store, &row, &[target(9)], &cases, 3).expect("recorded");
    };
    let mut store = place.store();
    write(&mut store, 1);
    std::thread::scope(|threads| {
        let writer = threads.spawn(|| (2..400).for_each(|at| write(&mut store, at)));
        while !writer.is_finished() {
            let reader = place.reader();
            let read = case_history(&reader, "p", "t", "").expect("history");
            assert_eq!(read.len(), names.len());
            assert_eq!(
                last_case_count(&reader, "p", "t").expect("count"),
                Some(200)
            );
            recent_runs_known(&reader, 5, &mut Default::default()).expect("recent runs");
        }
    });
}

/// Every reader the status view and a run use, on a store holding one run: none asks the store for
/// its schema again once the reader is open.
#[test]
fn a_reader_asks_the_store_its_schema_once_when_it_opens() {
    let place = Place::new();
    let one = [case("a", 1)];
    record(&mut place.store(), &run("r1", 0), &[target(1)], &one, 5).expect("record");
    let mut reader = place.reader();
    let sent = listen(reader.connection_mut());
    let reader = &reader;
    let asked = || {
        let sent = sent.lock().expect("log");
        sent.iter()
            .filter(|sql| sql.contains("user_version"))
            .count()
    };
    let mut known = KnownFailures::default();
    let reads: [(&str, &mut dyn FnMut() -> bool); 10] = [
        ("recent_runs_known", &mut || {
            recent_runs_known(reader, 10, &mut known).is_ok()
        }),
        ("all_target_stats", &mut || all_target_stats(reader).is_ok()),
        ("all_case_stats", &mut || all_case_stats(reader).is_ok()),
        ("commands::read", &mut || {
            crate::commands::read(reader, 1, (crate::commands::Listing::all(10), 10)).is_ok()
        }),
        ("commands::activity", &mut || {
            crate::commands::activity(reader, 1, 90).is_ok()
        }),
        ("target_stats", &mut || {
            target_stats(reader, "p", "t").is_ok()
        }),
        ("last_case_count", &mut || {
            last_case_count(reader, "p", "t").is_ok()
        }),
        ("longest_case", &mut || {
            longest_case(reader, "p", "t").is_ok()
        }),
        ("case_history", &mut || {
            case_history(reader, "p", "t", "/w").is_ok()
        }),
        ("native_p95", &mut || native_p95(reader, "p", "u").is_ok()),
    ];
    let mut asks = Vec::new();
    for (name, read) in reads {
        let before = asked();
        assert!(read(), "{name} read");
        asks.push((name, asked() - before));
    }
    assert!(asks.iter().all(|(_, n)| *n == 0), "{asks:?}");
}
