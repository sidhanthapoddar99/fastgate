//! Reading the history: one target's run times, and each of its cases' times, for one project.

mod dispatch;
use super::cases::{Scope, histories};
use super::{CaseHistory, CaseStats, Stats};
use crate::Reader;
use crate::store::{BUSY_TIMEOUT, COMPLETION_SCHEMA, MIGRATIONS, TIMINGS_SCHEMA};
pub use dispatch::{Dispatch, Sample, dispatch_stats, dispatch_with, filtered_pass};
use fastgate_store::{Area, Home};
use rusqlite::Connection;
use std::path::Path;
use std::time::Duration;

/// How many rows of older builds a run reads before it starts its tests. What it reads only orders
/// the tests, so it takes the newest runs that have this many and leaves the rest.
const OLDER_ROWS_BEFORE_TESTS: usize = 40_000;

/// The home's store open for reading, or `None` when it holds no timings yet: no store file, a
/// store whose first setup never finished, or a store an older build set up before the timing
/// tables existed. A store that cannot be read is an error.
pub fn open_reader(home: &Home) -> fastgate_diag::Result<Option<Reader>> {
    open_reader_at(home.root())
}

/// As [`open_reader`], for a home that may not exist yet, so a command that only reads never
/// creates one: no home is `None`, as no store is.
pub fn open_reader_at(home_root: &Path) -> fastgate_diag::Result<Option<Reader>> {
    open_reader_within(home_root, BUSY_TIMEOUT)
}

/// As [`open_reader_at`], but it gives up after `wait` on a store that another program has locked.
pub fn open_reader_within(
    home_root: &Path,
    wait: Duration,
) -> fastgate_diag::Result<Option<Reader>> {
    let path = Area::Store.path(home_root);
    if !path.exists() {
        return Ok(None);
    }
    // An interrupted first setup leaves a file with no schema; the next writer finishes it, so
    // until then there is no history, never an error that stops the run before the writer.
    let reader = match Reader::open_wait(&path, MIGRATIONS, wait) {
        Ok(r) => r,
        Err(d) if d.code.id == fastgate_diag::codes::home::STORE_NOT_SET_UP.id => return Ok(None),
        Err(d) => return Err(d),
    };
    Ok((reader.schema().written >= TIMINGS_SCHEMA).then_some(reader))
}

/// The home's store as it is now, read from a private copy that makes and changes nothing in the
/// home, or `None` when there is no store or its first setup never finished.
pub fn snapshot_at(home_root: &Path) -> fastgate_diag::Result<Option<crate::Snapshot>> {
    let path = Area::Store.path(home_root);
    if !path.exists() {
        return Ok(None);
    }
    match Reader::snapshot(&path, MIGRATIONS) {
        Ok(snapshot) => Ok(Some(snapshot)),
        Err(d) if d.code.id == fastgate_diag::codes::home::STORE_NOT_SET_UP.id => Ok(None),
        Err(d) => Err(d),
    }
}

/// The wall time of the target's full runs that ended `passed` or `failed`, summarised.
pub fn target_stats(
    reader: &Reader,
    project: &str,
    target: &str,
) -> fastgate_diag::Result<Option<Stats>> {
    wall_stats(reader, project, target, None, "")
}

/// Estimate from the newest five complete runs with this exact filter (or none for a full
/// run). Three similar runs move the median, while a single slow build cannot pull it up.
pub fn narrowed_stats(
    reader: &Reader,
    project: &str,
    target: &str,
    filter: Option<&str>,
) -> fastgate_diag::Result<Option<Stats>> {
    wall_stats(reader, project, target, filter, "LIMIT 5")
}

fn wall_stats(
    reader: &Reader,
    project: &str,
    target: &str,
    filter: Option<&str>,
    limit: &str,
) -> fastgate_diag::Result<Option<Stats>> {
    let completion = if reader.schema().written >= COMPLETION_SCHEMA {
        "AND t.completion = 'complete'"
    } else {
        ""
    };
    let times = query(
        reader,
        &format!(
            "SELECT t.wall_ns FROM target_run t JOIN run r ON r.id = t.run_id
             WHERE r.project = ?1 AND t.target = ?2 AND t.status IN ('passed', 'failed')
             AND r.filter IS ?3 {completion}
             ORDER BY r.started_ms DESC, r.id DESC {limit}"
        ),
        &[Some(project), Some(target), filter],
        |row| Ok(nanos(row.get(0)?)),
    )?;
    Ok(Stats::of(&times))
}

/// Every case of the project, or of one target, with its history, slowest newest time first.
pub fn case_stats(
    reader: &Reader,
    project: &str,
    target: Option<&str>,
) -> fastgate_diag::Result<Vec<CaseStats>> {
    Ok(cases(reader, Some(project), target)?
        .into_iter()
        .map(|(_, case)| case)
        .collect())
}

/// Keyed, individual cases with a judged attempt. A newer unjudged attempt does not
/// supersede the last observed pass or failure. The last one in the checkout at `worktree` counts
/// before a newer one of another checkout, whose files are others, and that one counts for a case
/// that this checkout never judged.
pub fn case_history(
    reader: &Reader,
    project: &str,
    target: &str,
    worktree: &str,
) -> fastgate_diag::Result<Vec<CaseHistory>> {
    let scope = Scope {
        project: Some(project),
        target: Some(target),
        worktree,
        older_rows: OLDER_ROWS_BEFORE_TESTS,
    };
    Ok(histories(reader, scope)?
        .into_iter()
        .filter_map(|((_, _, whole, key, _), attempts)| {
            if whole {
                return None;
            }
            Some(CaseHistory {
                case_key: key?,
                case_id: attempts.case_id,
                last_failed: attempts.failed_here.or(attempts.last_failed)?,
                passing: Stats::of(&attempts.passed),
            })
        })
        .collect())
}

/// Every project's cases, each with its project, slowest newest time first: what
/// [`case_stats`] gives for one project, read in one pass over the store, so the cost does not
/// grow with the number of projects.
pub fn all_case_stats(reader: &Reader) -> fastgate_diag::Result<Vec<(String, CaseStats)>> {
    cases(reader, None, None)
}

fn cases(
    reader: &Reader,
    project: Option<&str>,
    target: Option<&str>,
) -> fastgate_diag::Result<Vec<(String, CaseStats)>> {
    let scope = Scope {
        project,
        target,
        worktree: "",
        older_rows: usize::MAX,
    };
    let mut all: Vec<_> = histories(reader, scope)?
        .into_iter()
        .filter_map(|((project, target, whole, case_key, _), attempts)| {
            let case = CaseStats {
                target,
                case_key,
                case_id: attempts.case_id,
                whole,
                // A case that never passed has no time, so it is left out.
                stats: Stats::of(&attempts.passed)?,
                last_status: attempts.last_status,
            };
            Some((project, case))
        })
        .collect();
    all.sort_by(|a, b| b.1.stats.last_ms.total_cmp(&a.1.stats.last_ms));
    Ok(all)
}

pub(crate) fn query<T>(
    reader: &Reader,
    sql: &str,
    args: &[impl rusqlite::ToSql],
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> fastgate_diag::Result<Vec<T>> {
    let conn: &Connection = reader.connection();
    let run = || -> rusqlite::Result<Vec<T>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), map)?;
        rows.collect()
    };
    run().map_err(read_error)
}

pub(crate) fn read_error(e: rusqlite::Error) -> Box<fastgate_diag::Diagnostic> {
    fastgate_diag::Diagnostic::error(
        &fastgate_diag::codes::home::STORE_OPEN,
        format!("reading timings from the store failed: {e}"),
    )
    .boxed()
}

pub(crate) fn nanos(ns: i64) -> Duration {
    Duration::from_nanos(u64::try_from(ns).unwrap_or(0))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Store;
    use crate::timings::{CaseRow, Completion, RunRow, TargetRow, record};

    /// A run that started `at` milliseconds after a fixed moment, because the store refuses a run
    /// with no start time after 1970.
    pub(crate) fn run(id: &str, at: i64) -> RunRow {
        RunRow {
            id: id.into(),
            project: "p".into(),
            started_ms: 1_000 + at,
            commit: None,
            worktree: "/w".into(),
            width: 4,
            load_max: None,
            over_full: false,
            fastgate: "0".into(),
            filter: None,
        }
    }

    pub(crate) fn target(secs: u64) -> TargetRow {
        TargetRow {
            target: "t".into(),
            status: "passed".into(),
            completion: Completion::Complete,
            wall: Duration::from_secs(secs),
            waits: Default::default(),
            tests: Default::default(),
            tool: None,
            peak_bytes: None,
            peak_scope: None,
            log: None,
        }
    }

    pub(crate) fn case(id: &str, ms: u64) -> CaseRow {
        CaseRow {
            target: "t".into(),
            case_key: id.into(),
            case_id: id.into(),
            whole: false,
            attempt: 1,
            status: "passed".into(),
            duration: Some(Duration::from_millis(ms)),
            cpu: None,
            peak_bytes: None,
        }
    }

    #[test]
    fn a_run_with_no_start_time_is_refused_before_anything_is_written() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        let mut unset = run("1a22fe16aa0-e4fdb-1", 0);
        unset.started_ms = 0;
        let error = record(&mut store, &unset, &[target(1)], &[case("a", 1)], 5).expect_err("0");
        assert_eq!(error.code.id, "FG5012");
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let rows: i64 = reader
            .connection()
            .query_row("SELECT count(*) FROM target_run", [], |r| r.get(0))
            .expect("count");
        assert_eq!(rows, 0);
    }

    #[test]
    fn a_run_is_written_read_back_and_pruned() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        for (i, secs) in [5u64, 7, 6].into_iter().enumerate() {
            let at = i64::try_from(i).expect("small");
            let cases = [case("slow", 100 * secs), case("fast", 1)];
            record(
                &mut store,
                &run(&format!("r{i}"), at),
                &[target(secs)],
                &cases,
                2,
            )
            .expect("record");
        }
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let st = target_stats(&reader, "p", "t")
            .expect("stats")
            .expect("some");
        assert_eq!(st.runs, 2, "pruned to the last two runs");
        assert_eq!(st.last_ms, 6000.0);
        assert_eq!(st.previous_ms, Some(7000.0));
        let cases = case_stats(&reader, "p", Some("t")).expect("cases");
        assert_eq!(cases[0].case_id, "slow", "slowest first");
        assert_eq!(cases[0].stats.runs, 2);
        let runs: i64 = reader
            .connection()
            .query_row("SELECT count(*) FROM run", [], |r| r.get(0))
            .expect("count");
        assert_eq!(runs, 2, "a run with no target left is dropped");
        assert!(target_stats(&reader, "other", "t").expect("ok").is_none());
    }

    #[test]
    fn one_read_of_every_project_gives_each_projects_cases_as_its_own_read_does() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        for (i, project) in ["p", "q", "p"].into_iter().enumerate() {
            let at = i64::try_from(i).expect("small");
            let mut r = run(&format!("r{i}"), at);
            r.project = project.into();
            let ms = 10 * (u64::try_from(i).expect("small") + 1);
            let cases = [case("same", ms), case(project, 5)];
            record(&mut store, &r, &[target(1)], &cases, 5).expect("record");
        }
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let all = all_case_stats(&reader).expect("every project");
        for project in ["p", "q"] {
            let mut mine: Vec<CaseStats> = all
                .iter()
                .filter(|(p, _)| p == project)
                .map(|(_, c)| c.clone())
                .collect();
            mine.sort_by(|a, b| a.case_id.cmp(&b.case_id));
            let mut own = case_stats(&reader, project, None).expect("one project");
            own.sort_by(|a, b| a.case_id.cmp(&b.case_id));
            assert_eq!(mine, own, "{project}");
        }
        let same_in_p = all
            .iter()
            .find(|(p, c)| p == "p" && c.case_id == "same")
            .expect("p's case");
        assert_eq!(
            (same_in_p.1.stats.runs, same_in_p.1.stats.last_ms),
            (2, 30.0),
            "a case of the same name in another project stays apart"
        );
    }

    #[test]
    fn the_last_outcome_here_counts_before_a_newer_one_of_another_checkout() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        let ended = |id: &str, status: &str| CaseRow {
            status: status.into(),
            ..case(id, 1)
        };
        let runs = [
            (
                "/w",
                vec![ended("red here", "failed"), ended("green here", "passed")],
            ),
            (
                "/other",
                vec![
                    ended("red here", "passed"),
                    ended("green here", "failed"),
                    ended("red there", "failed"),
                ],
            ),
            ("/w", vec![ended("red here", "unjudged")]),
        ];
        for (i, (worktree, cases)) in runs.into_iter().enumerate() {
            let mut row = run(&format!("r{i}"), i64::try_from(i).expect("small"));
            row.worktree = worktree.into();
            record(&mut store, &row, &[target(1)], &cases, 5).expect("record");
        }
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let red = |worktree: &str| {
            let cases = case_history(&reader, "p", "t", worktree).expect("history");
            let red = cases.into_iter().filter(|case| case.last_failed);
            red.map(|case| case.case_id).collect::<Vec<_>>()
        };
        assert_eq!(red("/w"), ["red here", "red there"]);
        assert_eq!(red("/other"), ["green here", "red there"]);
        assert_eq!(red("/new"), ["green here", "red there"]);
    }

    #[test]
    fn estimates_follow_a_growing_suite_without_shortening_its_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).unwrap();
        for (i, secs) in [1, 1, 1, 1, 1, 1, 4, 5, 6, 5, 90].into_iter().enumerate() {
            let row = run(&format!("full{i}"), i as i64);
            record(&mut store, &row, &[target(secs)], &[], 30).unwrap();
        }
        let mut one = run("focused", 12);
        one.filter = Some("--filter parse".into());
        record(&mut store, &one, &[target(2)], &[], 30).unwrap();

        let reader = Reader::open(&path, MIGRATIONS).unwrap();
        let estimate = |f| narrowed_stats(&reader, "p", "t", f).unwrap().unwrap();
        assert_eq!(estimate(None).runs, 5);
        assert_eq!(estimate(None).p50_ms, 5000.0);
        assert_eq!(estimate(one.filter.as_deref()).p50_ms, 2000.0);
        let history = target_stats(&reader, "p", "t").unwrap().unwrap();
        assert_eq!(history.runs, 11);
        assert_eq!(history.p50_ms, 1000.0);
    }

    #[test]
    fn dispatch_names_only_the_latest_complete_pass_and_counts_a_retry_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).unwrap();
        let mut retry = case("new", 4);
        retry.attempt = 2;
        let mut failed = target(1);
        failed.status = "failed".into();
        let mut stopped = target(1);
        stopped.completion = Completion::Stopped;
        let changed = vec![case("new", 2), case("extra", 3), retry];
        for (at, filter, row, cases) in [
            (0, None, target(1), vec![case("old", 1)]),
            (1, Some("a"), target(1), changed),
            (2, Some("b"), target(1), vec![case("other", 5)]),
            (3, None, stopped, vec![case("partial", 6)]),
            (4, Some("a"), failed, vec![case("crashed", 7)]),
        ] {
            let mut r = run(&format!("r{at}"), at);
            r.filter = filter.map(str::to_owned);
            record(&mut store, &r, &[row], &cases, 10).unwrap();
        }
        let reader = Reader::open(&path, MIGRATIONS).unwrap();
        let names = |text: &str| {
            let mut got = None;
            let hints = dispatch_with(&reader, "p", [("t", false)], |_, sample| {
                got = sample.newest_cases(text).unwrap();
            })
            .unwrap();
            assert_eq!(hints["t"].tests, Some(Duration::from_millis(1)));
            got.unwrap()
        };
        let at = |ms: u64| std::time::SystemTime::UNIX_EPOCH + Duration::from_millis(1_000 + ms);
        assert_eq!(names("a"), (at(1), vec!["new".into(), "extra".into()]));
        assert_eq!(names("b"), (at(2), vec!["other".into()]));
        assert_eq!(names("c"), (at(0), vec!["old".into()]));
    }

    #[test]
    fn a_failed_run_can_raise_the_case_count_but_cannot_set_it_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).unwrap();
        for (at, status, count, expected) in [
            (0, "failed", 1, None),
            (1, "passed", 4, Some(4)),
            (2, "failed", 1, Some(4)),
            (3, "failed", 6, Some(6)),
        ] {
            let mut row = target(1);
            row.status = status.into();
            let cases: Vec<_> = (0..count).map(|i| case(&format!("case{i}"), 1)).collect();
            let r = run(&format!("r{at}"), at);
            record(&mut store, &r, &[row], &cases, 10).unwrap();
            let reader = Reader::open(&path, MIGRATIONS).unwrap();
            let hints = dispatch_stats(&reader, "p", [("t", false)]).unwrap();
            let hint = &hints["t"];
            assert_eq!(hint.cases.map(|n| n.get()), expected, "run {at}");
            assert_eq!(hint.tests, Some(Duration::from_millis(count)));
        }
    }

    #[test]
    fn a_filtered_run_never_stands_for_the_target_or_pushes_a_whole_run_out() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        record(
            &mut store,
            &run("whole", 0),
            &[target(180)],
            &[case("a", 50)],
            2,
        )
        .expect("record");
        for i in 1..=5 {
            let mut r = run(&format!("f{i}"), i);
            r.filter = Some("a".into());
            record(&mut store, &r, &[target(1)], &[case("a", 60)], 2).expect("record");
        }
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let st = target_stats(&reader, "p", "t")
            .expect("stats")
            .expect("the whole run");
        assert_eq!(
            (st.runs, st.last_ms),
            (1, 180_000.0),
            "only the whole run is the target's time"
        );
        let narrowed = |filter| narrowed_stats(&reader, "p", "t", Some(filter)).expect("stats");
        let st = narrowed("a").expect("the runs with this filter");
        assert_eq!((st.runs, st.p50_ms), (2, 1_000.0));
        assert_eq!(narrowed("b"), None, "another filter says nothing");
        let cases = case_stats(&reader, "p", Some("t")).expect("cases");
        assert_eq!(
            cases[0].stats.runs, 3,
            "the whole run and the newest two filtered runs"
        );
    }

    #[test]
    fn only_a_passed_case_gives_a_time_and_the_newest_row_gives_the_status() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        record(&mut store, &run("r0", 0), &[target(1)], &[case("a", 50)], 5).expect("record");
        let mut timed_out = case("a", 9000);
        timed_out.status = "failed".into();
        record(&mut store, &run("r1", 1), &[target(9)], &[timed_out], 5).expect("record");
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let cases = case_stats(&reader, "p", Some("t")).expect("cases");
        assert_eq!(cases[0].last_status, "failed");
        assert_eq!((cases[0].stats.runs, cases[0].stats.last_ms), (1, 50.0));
    }

    #[test]
    fn a_store_whose_first_setup_never_finished_is_no_history() {
        let dir = tempfile::tempdir().expect("temp");
        let path = Area::Store.path(dir.path());
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("mkdir");
        rusqlite::Connection::open(&path).expect("an empty store");
        assert!(open_reader_at(dir.path()).expect("no error").is_none());
    }
}

#[cfg(test)]
mod case_key_tests {
    use super::tests::{case, run, target};
    use super::*;
    use crate::Store;
    use crate::timings::record;

    #[test]
    fn history_groups_by_key_when_display_names_change_or_collide() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("store");
        let mut first = case("same display", 10);
        first.case_key = "opaque-1".to_owned();
        let mut second = case("same display", 20);
        second.case_key = "opaque-2".to_owned();
        record(
            &mut store,
            &run("first", 1),
            &[target(1)],
            &[first.clone(), second],
            5,
        )
        .expect("first");
        first.case_id = "different display".to_owned();
        record(&mut store, &run("second", 2), &[target(1)], &[first], 5).expect("second");
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let cases = case_stats(&reader, "p", None).expect("case stats");
        assert_eq!(cases.len(), 2);
        let first = cases
            .iter()
            .find(|r| r.case_key.as_deref() == Some("opaque-1"))
            .expect("first");
        assert_eq!(
            (first.case_id.as_str(), first.stats.runs),
            ("different display", 2)
        );
    }

    #[test]
    fn a_v2_store_upgrades_without_guessing_old_cases_private_ids() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut old = Store::open_at(&path, &MIGRATIONS[..2]).expect("v2");
        old.batch(|tx| {
            tx.execute_batch(
                "INSERT INTO run (id, project, started_ms, worktree, width, over_full, fast_gate)
                 VALUES ('legacy', 'p', 1, 'w', 1, 0, 'old');
                 INSERT INTO target_run (run_id, target, status, wall_ns)
                 VALUES ('legacy', 't', 'passed', 2000000);
                 INSERT INTO case_run (run_id, target, whole, case_id, attempt, status, duration_ns)
                 VALUES ('legacy', 't', 0, 'same display', 1, 'passed', 2000000);",
            )
        })
        .expect("legacy history");
        drop(old);
        let reader = Reader::open(&path, MIGRATIONS).expect("unmigrated reader");
        dispatch_with(&reader, "p", [("t", false)], |_, sample| {
            assert!(sample.newest_cases("same").unwrap().is_none());
        })
        .unwrap();
        let stats = target_stats(&reader, "p", "t").unwrap().unwrap();
        assert_eq!((stats.runs, stats.last_ms), (1, 2.0));
        drop(reader);
        let mut store = Store::open_at(&path, MIGRATIONS).expect("upgrade");
        record(
            &mut store,
            &run("keyed", 2),
            &[target(1)],
            &[case("same display", 10)],
            5,
        )
        .expect("new row");
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let stats = target_stats(&reader, "p", "t").unwrap().unwrap();
        assert_eq!(stats.runs, 2, "the old target still counts");
        let cases = case_stats(&reader, "p", None).expect("case stats");
        assert_eq!(cases.len(), 2);
        assert!(
            cases
                .iter()
                .any(|row| row.case_key.is_none() && row.stats.runs == 1)
        );
        assert!(
            cases
                .iter()
                .any(|row| row.case_key.is_some() && row.stats.runs == 1)
        );
    }
}
