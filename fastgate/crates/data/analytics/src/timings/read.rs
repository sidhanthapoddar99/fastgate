//! Reading the history: one target's run times, and each of its cases' times, for one project.

use super::{CaseHistory, CaseStats, Stats};
use crate::Reader;
use crate::store::{BUSY_TIMEOUT, CASE_KEYS_SCHEMA, COMPLETION_SCHEMA, MIGRATIONS, TIMINGS_SCHEMA};
use fastgate_store::{Area, Home};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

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
    Ok((reader.schema()?.written >= TIMINGS_SCHEMA).then_some(reader))
}

/// The wall time of the target's full runs that ended `passed` or `failed`, summarised.
pub fn target_stats(
    reader: &Reader,
    project: &str,
    target: &str,
) -> fastgate_diag::Result<Option<Stats>> {
    let completion = if reader.schema()?.written >= COMPLETION_SCHEMA {
        "AND t.completion = 'complete'"
    } else {
        ""
    };
    let times = query(
        reader,
        &format!(
            "SELECT t.wall_ns FROM target_run t JOIN run r ON r.id = t.run_id
             WHERE r.project = ?1 AND t.target = ?2 AND t.status IN ('passed', 'failed')
             AND r.filter IS NULL {completion}
             ORDER BY r.started_ms DESC, r.id DESC"
        ),
        &[project, target],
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
    let rows = case_rows(reader, Some(project), Some(target), worktree)?;
    Ok(histories(rows)
        .into_iter()
        .filter_map(|((_, _, whole, key, _), history)| {
            if whole {
                return None;
            }
            Some(CaseHistory {
                case_key: key?,
                case_id: history.case_id,
                last_failed: history.failed_here.or(history.last_failed)?,
                passing: Stats::of(&history.times),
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
    let mut all = by_case(case_rows(reader, project, target, "")?);
    all.sort_by(|a, b| b.1.stats.last_ms.total_cmp(&a.1.stats.last_ms));
    Ok(all)
}

/// Every attempt of the project's cases, or every project's, newest run first, each with whether
/// `worktree` made it.
fn case_rows(
    reader: &Reader,
    project: Option<&str>,
    target: Option<&str>,
    worktree: &str,
) -> fastgate_diag::Result<Vec<Row>> {
    let source = if reader.schema()?.written >= CASE_KEYS_SCHEMA {
        "SELECT run_id, target, whole, case_key, case_id, attempt, status, duration_ns, NULL AS legacy_id FROM keyed_case_run
         UNION ALL
         SELECT run_id, target, whole, NULL, case_id, attempt, status, duration_ns, case_id FROM case_run"
    } else {
        "SELECT c.*, NULL AS case_key, c.case_id AS legacy_id FROM case_run c"
    };
    // One project uses the project index; every project reads the case rows once.
    let projects = if project.is_some() {
        "r.project = ?1"
    } else {
        "?1 = ''"
    };
    query(
        reader,
        &format!(
            "SELECT r.project, c.target, c.whole, c.case_key, c.case_id, c.status, c.duration_ns,
         c.legacy_id, r.worktree = ?3
         FROM ({source}) c JOIN run r ON r.id = c.run_id
         WHERE {projects} AND (?2 = '' OR c.target = ?2)
         ORDER BY r.started_ms DESC, r.id DESC, c.attempt DESC"
        ),
        &[project.unwrap_or(""), target.unwrap_or(""), worktree],
        |row| {
            Ok(Row {
                project: row.get(0)?,
                target: row.get(1)?,
                whole: row.get(2)?,
                case_key: row.get(3)?,
                case_id: row.get(4)?,
                status: row.get(5)?,
                ns: row.get(6)?,
                legacy_id: row.get(7)?,
                here: row.get(8)?,
            })
        },
    )
}

/// Each case's stats from its rows, newest first. The newest row gives the last status; only a
/// passed case's time says how long the case takes, because a failed one may stop early and a
/// timed-out one stops at its cap. A case that never passed has no stats and is left out.
fn by_case(rows: Vec<Row>) -> Vec<(String, CaseStats)> {
    histories(rows)
        .into_iter()
        .filter_map(|((project, target, whole, case_key, _), history)| {
            let case = CaseStats {
                target,
                case_key,
                case_id: history.case_id,
                whole,
                stats: Stats::of(&history.times)?,
                last_status: history.last_status,
            };
            Some((project, case))
        })
        .collect()
}

type Identity = (String, String, bool, Option<String>, Option<String>);

struct History {
    case_id: String,
    last_status: String,
    last_failed: Option<bool>,
    /// The same in the checkout that the rows were read for.
    failed_here: Option<bool>,
    times: Vec<Duration>,
}

fn histories(rows: Vec<Row>) -> BTreeMap<Identity, History> {
    let mut cases = BTreeMap::<_, History>::new();
    for r in rows {
        let failed = match r.status.as_str() {
            "passed" => Some(false),
            "failed" => Some(true),
            _ => None,
        };
        let entry = cases
            .entry((r.project, r.target, r.whole, r.case_key, r.legacy_id))
            .or_insert_with(|| History {
                case_id: r.case_id,
                last_status: r.status,
                last_failed: None,
                failed_here: None,
                times: Vec::new(),
            });
        entry.last_failed = entry.last_failed.or(failed);
        entry.failed_here = entry.failed_here.or(failed.filter(|_| r.here));
        entry
            .times
            .extend(r.ns.filter(|_| failed == Some(false)).map(nanos));
    }
    cases
}

/// One attempt of a case as the store holds it.
struct Row {
    project: String,
    target: String,
    whole: bool,
    case_key: Option<String>,
    legacy_id: Option<String>,
    case_id: String,
    status: String,
    ns: Option<i64>,
    /// Whether the checkout that the rows were read for made it.
    here: bool,
}

pub(crate) fn query<T>(
    reader: &Reader,
    sql: &str,
    args: &[&str],
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> fastgate_diag::Result<Vec<T>> {
    let conn: &Connection = reader.connection();
    let run = || -> rusqlite::Result<Vec<T>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), map)?;
        rows.collect()
    };
    run().map_err(|e| {
        fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::home::STORE_OPEN,
            format!("reading timings from the store failed: {e}"),
        )
        .boxed()
    })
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
