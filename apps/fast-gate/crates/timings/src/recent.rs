//! The machine-wide history the views show: the newest runs of every project with their targets
//! and failed cases, and every target's summary.

use super::Stats;
use super::read::{COMPLETION_SCHEMA, nanos, query};
use fast_gate_home::Reader;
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
    pub fast_gate: String,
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

/// The newest `limit` runs of every project, newest first.
pub fn recent_runs(reader: &Reader, limit: usize) -> fast_gate_diag::Result<Vec<RecentRun>> {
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
    for (run, failure) in failures(reader, &limit)? {
        if let Some(&i) = at.get(&run) {
            runs[i].failures.push(failure);
        }
    }
    Ok(runs)
}

/// The newest `limit` runs, newest first, with no targets yet.
fn runs(reader: &Reader, limit: &str) -> fast_gate_diag::Result<Vec<RecentRun>> {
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
                fast_gate: row.get(6)?,
                targets: Vec::new(),
                failures: Vec::new(),
            })
        },
    )
}

/// The targets of the newest `limit` runs, each with its run's ID. A store from before targets
/// recorded whether they finished counts every target as finished, as it did then.
fn targets(reader: &Reader, limit: &str) -> fast_gate_diag::Result<Vec<(String, RecentTarget)>> {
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

fn failures(reader: &Reader, limit: &str) -> fast_gate_diag::Result<Vec<(String, Failure)>> {
    let source = if reader.schema()?.written >= 3 {
        "SELECT run_id, target, case_id, attempt, status, duration_ns FROM keyed_case_run
         UNION ALL SELECT run_id, target, case_id, attempt, status, duration_ns FROM case_run"
    } else {
        "SELECT run_id, target, case_id, attempt, status, duration_ns FROM case_run"
    };
    query(
        reader,
        &format!(
            "SELECT c.run_id, c.target, c.case_id, c.attempt, c.duration_ns FROM ({source}) c
             JOIN (SELECT id FROM run ORDER BY started_ms DESC, id DESC LIMIT ?1) r
             ON r.id = c.run_id WHERE c.status = 'failed' ORDER BY c.target, c.case_id, c.attempt"
        ),
        &[limit],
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
pub fn all_target_stats(reader: &Reader) -> fast_gate_diag::Result<Vec<(String, String, Stats)>> {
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
