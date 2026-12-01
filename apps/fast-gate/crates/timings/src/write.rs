//! Writing a run's times in one batch, and pruning each target's history to its last runs.

use super::{CaseRow, Completion, RunRow, TargetRow};
use fast_gate_diag::{Diagnostic, codes::home as code};
use fast_gate_home::Store;
use rusqlite::{Transaction, params};
use std::time::Duration;

/// How many runs of each target the store keeps. Older runs of that target, and their cases, are
/// dropped by the batch that writes a newer one.
pub const KEEP_RUNS: usize = 50;

/// Writes one run, its targets and its cases in one transaction, then prunes each target it ran to
/// its last `keep` runs. A run row with no target left is dropped too. A run with no start time
/// after 1970 is refused before the batch.
pub fn record(
    store: &mut Store,
    run: &RunRow,
    targets: &[TargetRow],
    cases: &[CaseRow],
    keep: usize,
) -> fast_gate_diag::Result<()> {
    if run.started_ms <= 0 {
        return Err(no_start_time(&run.id));
    }
    store.batch(|tx| {
        insert_run(tx, run)?;
        for t in targets {
            insert_target(tx, &run.id, t)?;
        }
        for c in cases {
            insert_case(tx, &run.id, c)?;
        }
        for t in targets {
            prune(tx, &run.project, &t.target, keep)?;
        }
        tx.execute(
            "DELETE FROM run WHERE project = ?1 AND id NOT IN (SELECT run_id FROM target_run)",
            [&run.project],
        )?;
        Ok(())
    })
}

/// `FG5012`: run `id` has no start time after 1970, so it is not written. History is ordered by
/// the start, and the prune drops the oldest runs first, so such a run would sort among the oldest
/// and be among the first dropped.
pub fn no_start_time(id: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::STORE_WRITE,
        format!(
            "run `{id}` was not kept in the store: it has no start time after 1970, and history is ordered by its start"
        ),
    ))
}

fn insert_run(tx: &Transaction<'_>, run: &RunRow) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT INTO run (id, project, started_ms, commit_id, worktree, width, load_max, over_full, fast_gate, filter)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            run.id,
            run.project,
            run.started_ms,
            run.commit,
            run.worktree,
            run.width,
            run.load_max,
            run.over_full,
            run.fast_gate,
            run.filter,
        ],
    )
}

fn insert_target(tx: &Transaction<'_>, run_id: &str, t: &TargetRow) -> rusqlite::Result<usize> {
    let completion = match t.completion {
        Completion::Complete => "complete",
        Completion::Stopped => "stopped",
    };
    tx.execute(
        "INSERT INTO target_run
           (run_id, target, status, wall_ns, tool, peak_bytes, peak_scope, log, completion)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            run_id,
            t.target,
            t.status,
            nanos(t.wall),
            t.tool,
            t.peak_bytes.map(clamp),
            t.peak_scope,
            t.log,
            completion,
        ],
    )
}

fn insert_case(tx: &Transaction<'_>, run_id: &str, c: &CaseRow) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT INTO keyed_case_run
           (run_id, target, whole, case_key, case_id, attempt, status, duration_ns, cpu_ns, peak_bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            run_id,
            c.target,
            c.whole,
            c.case_key,
            c.case_id,
            c.attempt,
            c.status,
            c.duration.map(nanos),
            c.cpu.map(nanos),
            c.peak_bytes.map(clamp),
        ],
    )
}

/// Keeps the target's rows in the project's newest `keep` whole runs of it, and in its newest `keep`
/// partial runs that are not older than those. Filtered and stopped runs keep their case history
/// under that separate limit, so they never push a whole run out.
fn prune(tx: &Transaction<'_>, project: &str, target: &str, keep: usize) -> rusqlite::Result<()> {
    let partial = "(r.filter IS NOT NULL OR t.completion = 'stopped')";
    let whole = "SELECT r.started_ms FROM target_run t JOIN run r ON r.id = t.run_id
                 WHERE r.project = ?1 AND t.target = ?2 AND r.filter IS NULL
                 AND t.completion = 'complete'
                 ORDER BY r.started_ms DESC, r.id DESC LIMIT 1 OFFSET ?3 - 1";
    let partial_runs = format!(
        "SELECT t.run_id FROM target_run t JOIN run r ON r.id = t.run_id
         WHERE r.project = ?1 AND t.target = ?2 AND {partial}
         ORDER BY r.started_ms DESC, r.id DESC LIMIT ?3"
    );
    let old = format!(
        "SELECT t.run_id FROM target_run t JOIN run r ON r.id = t.run_id
         WHERE r.project = ?1 AND t.target = ?2
         AND (r.started_ms < COALESCE(({whole}), -1)
              OR ({partial} AND t.run_id NOT IN ({partial_runs})))"
    );
    let keep = i64::try_from(keep).unwrap_or(i64::MAX);
    tx.execute(
        &format!("DELETE FROM keyed_case_run WHERE target = ?2 AND run_id IN ({old})"),
        params![project, target, keep],
    )?;
    tx.execute(
        &format!("DELETE FROM case_run WHERE target = ?2 AND run_id IN ({old})"),
        params![project, target, keep],
    )?;
    tx.execute(
        &format!("DELETE FROM target_run WHERE target = ?2 AND run_id IN ({old})"),
        params![project, target, keep],
    )?;
    Ok(())
}

/// A duration in whole nanoseconds, capped at what SQLite's integer holds.
pub(crate) fn nanos(d: Duration) -> i64 {
    i64::try_from(d.as_nanos()).unwrap_or(i64::MAX)
}

fn clamp(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}
