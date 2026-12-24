//! Writing a run's times in one batch, and pruning each target's history to its last runs.

use super::cases::{CaseSets, pack_older_rows};
use super::{CaseRow, Completion, RunRow, TargetRow};
use crate::Store;
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::{CachedStatement, Statement, Transaction, params};
use std::sync::LazyLock;
use std::time::Duration;

#[cfg(test)]
mod tests;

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
) -> fastgate_diag::Result<()> {
    if run.started_ms <= 0 {
        return Err(no_start_time(&run.id));
    }
    store.batch(|tx| insert_rows(tx, run, targets, cases, keep))?;
    store.tidy(pack_older_rows);
    Ok(())
}

/// The writes of [`record`], for a batch that holds more than one run's rows.
pub(crate) fn insert_rows(
    tx: &Transaction<'_>,
    run: &RunRow,
    targets: &[TargetRow],
    cases: &[CaseRow],
    keep: usize,
) -> rusqlite::Result<()> {
    insert_run(tx, run)?;
    let mut insert = tx.prepare_cached(INSERT_TARGET)?;
    for t in targets {
        insert_target(&mut insert, &run.id, t)?;
    }
    let cases = CaseSets::new(cases);
    cases.insert(tx, &run.project, &run.id)?;
    let mut prune = Prune::prepare(tx)?;
    for t in targets {
        prune.run(&run.project, &t.target, keep)?;
    }
    cases.sweep_names(tx, &run.project)?;
    tx.prepare_cached(
        "DELETE FROM run WHERE project = ?1 AND id NOT IN (SELECT run_id FROM target_run)",
    )?
    .execute([&run.project])?;
    Ok(())
}

/// `FG5012`: run `id` has no start time after 1970, so it is not written. History is ordered by
/// the start, and the prune drops the oldest runs first, so such a run would sort among the oldest
/// and be among the first dropped.
pub fn no_start_time(id: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::STORE_WRITE,
        format!(
            "run `{id}` was not kept in the store: it has no start time after 1970, and history is ordered by its start"
        ),
    ).boxed()
}

fn insert_run(tx: &Transaction<'_>, run: &RunRow) -> rusqlite::Result<usize> {
    tx.prepare_cached(
        "INSERT INTO run (id, project, started_ms, commit_id, worktree, width, load_max, over_full, fast_gate, filter)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?
    .execute(params![
        run.id,
        run.project,
        run.started_ms,
        run.commit,
        run.worktree,
        run.width,
        run.load_max,
        run.over_full,
        run.fastgate,
        run.filter,
    ])
}

const INSERT_TARGET: &str = "INSERT INTO target_run
   (run_id, target, status, wall_ns, tool, peak_bytes, peak_scope, log, completion,
    others_wait_ns, broker_wait_ns, last_case, last_alone_ns, setup_ns, setup_tests_ns,
    setup_most, setup_most_ns, setup_most_times)
 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)";

fn insert_target(
    insert: &mut Statement<'_>,
    run_id: &str,
    t: &TargetRow,
) -> rusqlite::Result<usize> {
    let completion = match t.completion {
        Completion::Complete => "complete",
        Completion::Stopped => "stopped",
    };
    let (last, [alone, setup, tests], most, [took, times]) = t.tests.values();
    insert.execute(params![
        run_id,
        t.target,
        t.status,
        nanos(t.wall),
        t.tool,
        t.peak_bytes.map(clamp),
        t.peak_scope,
        t.log,
        completion,
        t.waits.others.map(nanos),
        t.waits.broker.map(nanos),
        last,
        alone,
        setup,
        tests,
        most,
        took,
        times,
    ])
}

/// The prune's statements, compiled once per batch and run for every target in it. SQLite
/// recompiles a statement whose `LIMIT` takes a parameter each time its bindings are cleared, so
/// they are held for the whole batch rather than taken from the cache per target.
struct Prune<'tx>([CachedStatement<'tx>; 3]);

impl<'tx> Prune<'tx> {
    fn prepare(tx: &'tx Transaction<'_>) -> rusqlite::Result<Self> {
        let [cases, old_cases, targets] = &*PRUNE;
        Ok(Self([
            tx.prepare_cached(cases)?,
            tx.prepare_cached(old_cases)?,
            tx.prepare_cached(targets)?,
        ]))
    }

    /// Keeps the target's rows in the project's newest `keep` whole runs of it, and in its newest
    /// `keep` partial runs that are not older than those. Filtered and stopped runs keep their case
    /// history under that separate limit, so they never push a whole run out.
    fn run(&mut self, project: &str, target: &str, keep: usize) -> rusqlite::Result<()> {
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        for delete in &mut self.0 {
            delete.execute(params![project, target, keep])?;
        }
        Ok(())
    }
}

/// The prune's three deletes, in order: the two tables of rows that older builds wrote, then the
/// target rows those deletes select by, which take the packed cases with them. Built once per
/// process, so every batch asks the cache for the same text.
static PRUNE: LazyLock<[String; 3]> = LazyLock::new(|| {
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
    ["keyed_case_run", "case_run", "target_run"]
        .map(|table| format!("DELETE FROM {table} WHERE target = ?2 AND run_id IN ({old})"))
});

/// A duration in whole nanoseconds, capped at what SQLite's integer holds.
pub(crate) fn nanos(d: Duration) -> i64 {
    i64::try_from(d.as_nanos()).unwrap_or(i64::MAX)
}

pub(crate) fn clamp(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}
