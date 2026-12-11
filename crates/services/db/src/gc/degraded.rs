//! Reconcile a shard loss before restarting or retiring the owned set.

use super::{Report, copies_of, finish_report, prepared_tree};
use crate::Borrowers;
use crate::ident;
use crate::records::{self, RunRow};
use crate::runfile::{CLOSING_EXTENSION, RunFile};
use crate::server::{self, Record, sql_error};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_queue::TreeState;
use std::collections::BTreeMap;
use std::path::Path;

/// The caller holds the server exclusively. Validate every borrower before changing the set.
pub(crate) fn recover_degraded(
    dir: &Path,
    record: &Record,
    password: &str,
    available: &[usize],
    queue: Option<Borrowers<'_>>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    for (index, shard) in record.shards.iter().enumerate() {
        if !available.contains(&index) && crate::docker::inspect(&shard.container_id)?.is_some() {
            return Err(problem(format!(
                "the broker cannot verify the contents of {}",
                shard.container
            )));
        }
    }
    let files = run_files(dir, record)?;
    for run in files.values() {
        retired(queue, &run.queue_run)?;
    }
    let survivors = live_registrations(record, password, available)?;
    for (_, row) in &survivors {
        retired(queue, &row.queue_run)?;
        if files
            .get(&row.run)
            .is_some_and(|run| run.queue_run != row.queue_run)
        {
            return Err(problem(format!(
                "run {} has conflicting retirement records",
                row.run
            )));
        }
    }
    for run in files.values() {
        let queue = queue.expect("the preflight proved this run's tree retired");
        let closed = crate::session::finish_available(run, queue, available);
        let failed = closed.failures.first().cloned();
        finish_report(run, closed, report);
        if let Some(failed) = failed {
            return Err(failed.boxed());
        }
    }
    forget_without_files(record, password, &files, survivors)?;
    if server::has_run_files(dir)? || !super::shards_empty(record, password, available)? {
        return Err(problem(
            "the surviving shards have objects of unknown ownership",
        ));
    }
    Ok(())
}

fn retired(queue: Option<Borrowers<'_>>, run: &RunId) -> fastgate_diag::Result<()> {
    if prepared_tree(queue, run) != TreeState::Exited {
        return Err(problem(format!(
            "the queue has not proved borrower {run} retired"
        )));
    }
    Ok(())
}

fn run_files(dir: &Path, record: &Record) -> fastgate_diag::Result<BTreeMap<String, RunFile>> {
    let folder = dir.join("runs");
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(server::state_error(&folder, "read", &e)),
    };
    let mut runs = BTreeMap::new();
    for entry in entries {
        let path = entry
            .map_err(|e| server::state_error(&folder, "read", &e))?
            .path();
        if !path
            .extension()
            .is_some_and(|ext| ext == "json" || ext == CLOSING_EXTENSION)
        {
            continue;
        }
        let run = RunFile::read(&path)?;
        let ports_match = run
            .ports
            .iter()
            .copied()
            .eq(record.shards.iter().map(|shard| shard.port));
        let valid = ident::is_run(&run.run)
            && run.cases_dir == folder.join(&run.run)
            && path
                .file_stem()
                .is_some_and(|name| name == run.run.as_str())
            && record.identity == run.identity
            && ports_match;
        if !valid || runs.insert(run.run.clone(), run).is_some() {
            return Err(problem(format!(
                "{} disagrees with the owned shard record",
                path.display()
            )));
        }
    }
    Ok(runs)
}

fn live_registrations(
    record: &Record,
    password: &str,
    available: &[usize],
) -> fastgate_diag::Result<Vec<(usize, RunRow)>> {
    let mut all = Vec::new();
    for &index in available {
        let rows = server::management(record.shards[index].port, password)
            .and_then(|mut connection| records::runs(&mut connection))
            .map_err(|e| sql_error("read the surviving shard's registrations", &e))?;
        all.extend(rows.into_iter().map(|row| (index, row)));
    }
    Ok(all)
}

fn forget_without_files(
    record: &Record,
    password: &str,
    files: &BTreeMap<String, RunFile>,
    survivors: Vec<(usize, RunRow)>,
) -> fastgate_diag::Result<()> {
    for (index, row) in survivors {
        if files.contains_key(&row.run) {
            continue;
        }
        let mut connection = server::management(record.shards[index].port, password)
            .map_err(|e| sql_error("reach a surviving shard", &e))?;
        if !copies_of(&mut connection, &row.run)?.is_empty() {
            return Err(problem(format!(
                "run {} has copies but no cleanup record",
                row.run
            )));
        }
        records::forget_run(&mut connection, &row.run)
            .map_err(|e| sql_error("forget the retired registration", &e))?;
    }
    Ok(())
}

fn problem(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::SERVER_NOT_READY, cause).boxed()
}
