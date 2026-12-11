//! The machine-wide history the views show: the newest runs of every project with their targets
//! and failed cases, and every target's summary.

use super::Stats;
use super::read::{nanos, query};
use crate::Reader;
use crate::store::{CASE_KEYS_SCHEMA, COMPLETION_SCHEMA};
use std::collections::BTreeMap;
use std::time::Duration;

/// One finished run, its targets and its failed attempts.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentRun {
    pub id: String,
    pub project: String,
    pub started_ms: i64,
    pub commit: Option<String>,
    pub worktree: String,
    pub filter: Option<String>,
    pub fastgate: String,
    pub targets: Vec<RecentTarget>,
    pub failures: Vec<Failure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentTarget {
    pub target: String,
    pub status: String,
    /// False when fail fast cut its selection short. A store from before completion was kept
    /// says complete, as its readers always took it.
    pub complete: bool,
    pub wall: Duration,
    pub peak_bytes: Option<u64>,
    pub log: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub target: String,
    pub case_id: String,
    pub attempt: u32,
    pub duration: Option<Duration>,
}

/// The failed cases of the runs a reader already read, by run. A run, its targets and its cases
/// are written in one transaction and never changed after, so a later read asks only for the runs
/// it has not seen, through the case tables' run index, instead of scanning every case row.
/// Pruning only removes a target's rows, so a kept failure of a target its run no longer has is
/// dropped.
#[derive(Debug, Default)]
pub struct KnownFailures(BTreeMap<String, Vec<Failure>>);

/// The newest `limit` runs of every project, newest first.
pub fn recent_runs(reader: &Reader, limit: usize) -> fastgate_diag::Result<Vec<RecentRun>> {
    recent_runs_known(reader, limit, &mut KnownFailures::default())
}

/// As [`recent_runs`], reading the failed cases only of runs `known` does not hold, and leaving
/// in `known` the failures of the runs read now.
pub fn recent_runs_known(
    reader: &Reader,
    limit: usize,
    known: &mut KnownFailures,
) -> fastgate_diag::Result<Vec<RecentRun>> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX).to_string();
    let mut runs = runs(reader, &limit)?;
    let at: BTreeMap<String, usize> = runs
        .iter()
        .enumerate()
        .map(|(i, r)| (r.id.clone(), i))
        .collect();
    for (run, target) in targets(reader, &limit)? {
        if let Some(&i) = at.get(&run) {
            runs[i].targets.push(target);
        }
    }
    attach_failures(reader, &mut runs, known)?;
    Ok(runs)
}

/// Gives each run its failed cases: kept ones for runs `known` holds, read ones for the rest.
/// `known` is left holding the runs given.
fn attach_failures(
    reader: &Reader,
    runs: &mut [RecentRun],
    known: &mut KnownFailures,
) -> fastgate_diag::Result<()> {
    let unseen: Vec<&str> = runs
        .iter()
        .map(|r| r.id.as_str())
        .filter(|id| !known.0.contains_key(*id))
        .collect();
    let mut fresh: BTreeMap<String, Vec<Failure>> = unseen
        .iter()
        .map(|id| ((*id).to_owned(), Vec::new()))
        .collect();
    // In chunks, so a store with very many runs stays inside SQLite's parameter limit; each
    // run's rows come from one chunk, in order.
    for chunk in unseen.chunks(500) {
        for (run, failure) in failures(reader, chunk)? {
            fresh.entry(run).or_default().push(failure);
        }
    }
    let mut kept = BTreeMap::new();
    for run in runs.iter_mut() {
        let all = fresh
            .remove(&run.id)
            .or_else(|| known.0.remove(&run.id))
            .unwrap_or_default();
        run.failures = all
            .iter()
            .filter(|f| run.targets.iter().any(|t| t.target == f.target))
            .cloned()
            .collect();
        kept.insert(run.id.clone(), all);
    }
    known.0 = kept;
    Ok(())
}

/// The newest `limit` runs, newest first, with no targets yet.
fn runs(reader: &Reader, limit: &str) -> fastgate_diag::Result<Vec<RecentRun>> {
    query(
        reader,
        "SELECT id, project, started_ms, commit_id, worktree, filter, fast_gate FROM run
         ORDER BY started_ms DESC, id DESC LIMIT ?1",
        &[limit],
        |row| {
            Ok(RecentRun {
                id: row.get(0)?,
                project: row.get(1)?,
                started_ms: row.get(2)?,
                commit: row.get(3)?,
                worktree: row.get(4)?,
                filter: row.get(5)?,
                fastgate: row.get(6)?,
                targets: Vec::new(),
                failures: Vec::new(),
            })
        },
    )
}

/// The targets of the newest `limit` runs, each with its run's ID. A store from before targets
/// recorded whether they finished counts every target as finished, as it did then.
fn targets(reader: &Reader, limit: &str) -> fastgate_diag::Result<Vec<(String, RecentTarget)>> {
    let completion = if reader.schema()?.written >= COMPLETION_SCHEMA {
        "t.completion = 'complete'"
    } else {
        "1"
    };
    query(
        reader,
        &format!(
            "SELECT t.run_id, t.target, t.status, {completion}, t.wall_ns, t.peak_bytes, t.log
             FROM target_run t JOIN (SELECT id FROM run ORDER BY started_ms DESC, id DESC
             LIMIT ?1) r ON r.id = t.run_id ORDER BY t.target"
        ),
        &[limit],
        |row| {
            let peak: Option<i64> = row.get(5)?;
            Ok((
                row.get::<_, String>(0)?,
                RecentTarget {
                    target: row.get(1)?,
                    status: row.get(2)?,
                    complete: row.get(3)?,
                    wall: nanos(row.get(4)?),
                    peak_bytes: peak.and_then(|p| u64::try_from(p).ok()),
                    log: row.get(6)?,
                },
            ))
        },
    )
}

/// The failed attempts of the runs `ids`, each with its run's ID, found through each case table's
/// primary key, which leads with the run.
fn failures(reader: &Reader, ids: &[&str]) -> fastgate_diag::Result<Vec<(String, Failure)>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = (1..=ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let from = |table: &str| {
        format!(
            "SELECT run_id, target, case_id, attempt, duration_ns FROM {table}
             WHERE run_id IN ({list}) AND status = 'failed'"
        )
    };
    let source = if reader.schema()?.written >= CASE_KEYS_SCHEMA {
        format!("{} UNION ALL {}", from("keyed_case_run"), from("case_run"))
    } else {
        from("case_run")
    };
    query(
        reader,
        &format!(
            "SELECT run_id, target, case_id, attempt, duration_ns FROM ({source})
             ORDER BY target, case_id, attempt"
        ),
        ids,
        |row| {
            let ns: Option<i64> = row.get(4)?;
            Ok((
                row.get(0)?,
                Failure {
                    target: row.get(1)?,
                    case_id: row.get(2)?,
                    attempt: row.get(3)?,
                    duration: ns.map(nanos),
                },
            ))
        },
    )
}

/// Every project's targets with a full run that ended `passed` or `failed`, with their summary,
/// read in one query, as [`super::target_stats`] reads one.
pub fn all_target_stats(reader: &Reader) -> fastgate_diag::Result<Vec<(String, String, Stats)>> {
    let completion = if reader.schema()?.written >= COMPLETION_SCHEMA {
        "AND t.completion = 'complete'"
    } else {
        ""
    };
    let rows = query(
        reader,
        &format!(
            "SELECT r.project, t.target, t.wall_ns FROM target_run t JOIN run r ON r.id = t.run_id
             WHERE t.status IN ('passed', 'failed') AND r.filter IS NULL {completion}
             ORDER BY r.started_ms DESC, r.id DESC"
        ),
        &[],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                nanos(row.get(2)?),
            ))
        },
    )?;
    let mut walls: BTreeMap<(String, String), Vec<Duration>> = BTreeMap::new();
    for (project, target, wall) in rows {
        walls.entry((project, target)).or_default().push(wall);
    }
    Ok(walls
        .into_iter()
        .filter_map(|((project, target), times)| Some((project, target, Stats::of(&times)?)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timings::read::tests::{case, run, target};
    use crate::timings::{CaseRow, TargetRow, record};
    use crate::{Store, store::MIGRATIONS};

    #[test]
    fn kept_failures_match_a_fresh_read_and_a_pruned_targets_failure_is_dropped() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        let failed = |target: &str, id: &str| CaseRow {
            target: target.into(),
            status: "failed".into(),
            ..case(id, 5)
        };
        let u = TargetRow {
            target: "u".into(),
            ..target(1)
        };
        let cases = [failed("t", "bad-t"), failed("u", "bad-u")];
        record(&mut store, &run("r0", 0), &[target(1), u], &cases, 1).expect("r0");
        let mut known = KnownFailures::default();
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let first = recent_runs_known(&reader, 10, &mut known).expect("first");
        assert_eq!(first[0].failures.len(), 2);
        // Keeping one run of `t` prunes r0's `t` rows; r0 stays for its `u`.
        record(
            &mut store,
            &run("r1", 1),
            &[target(1)],
            &[case("good", 5)],
            1,
        )
        .expect("r1");
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let again = recent_runs_known(&reader, 10, &mut known).expect("again");
        let fresh = recent_runs(&reader, 10).expect("fresh");
        assert_eq!(again, fresh, "the kept failures match a fresh read");
        let r0 = again
            .iter()
            .find(|r| r.id == "r0")
            .expect("r0 keeps target u");
        let targets: Vec<&str> = r0.failures.iter().map(|f| f.target.as_str()).collect();
        assert_eq!(targets, ["u"]);
    }
}
