//! Reconcile a shard loss before restarting or retiring the owned set.

use super::{Report, copies_of, finish_report, prepared_tree};
use crate::Borrowers;
use crate::ident;
use crate::records::{self, RunRow};
use crate::runfile::RunFile;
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
        if !available.contains(&index) && !crate::docker::ended(&shard.container_id)? {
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
    // A server made for one run alone needs no proof of empty: what its runs left goes with it.
    let empty = record.dedicated || super::shards_empty(record, password, available)?;
    if server::has_run_files(dir)? || !empty {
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
    let mut runs = BTreeMap::new();
    for path in server::run_paths(dir)? {
        let path = path?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Shard;
    use std::process::Command;
    use std::time::Duration;

    fn docker(args: &[&str]) -> String {
        let out = Command::new("docker").args(args).output().expect("docker");
        assert!(out.status.success(), "docker {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// A container of `fixture` that runs `script`, without `--rm`, so the test says when it goes.
    fn container(fixture: &crate::test_fixture::Fixture, script: &str) -> String {
        let label = fixture.label();
        let mut args = vec!["run", "-d", "--memory", "64m", "--label", &label];
        args.extend(["postgres:19.0-alpine", "sh", "-c", script]);
        docker(&args)
    }

    fn recover(dir: &Path, id: &str) -> fastgate_diag::Result<()> {
        let shard = Shard {
            container: "fastgate-pg-ending".into(),
            container_id: id.into(),
            port: 1,
        };
        let record = Record {
            format: 0,
            identity: "ending".into(),
            image: String::new(),
            image_id: String::new(),
            settings: Vec::new(),
            shards: vec![shard],
            dedicated: true,
        };
        recover_degraded(dir, &record, "", &[], None, &mut Report::default())
    }

    /// Docker removes a stopped server a moment after its end. A run that comes in that moment
    /// waits for the removal. A server that still runs is never taken for a lost one.
    #[test]
    fn a_stopped_shard_that_docker_has_yet_to_remove_is_waited_for() {
        let fixture = crate::test_fixture::Fixture::new().expect("fixture");
        let home = tempfile::tempdir().unwrap();
        let stopped = container(&fixture, "exit 0");
        docker(&["wait", &stopped]);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_secs(1));
                docker(&["rm", &stopped]);
            });
            recover(home.path(), &stopped).expect("the lost shard's server starts again");
        });

        let running = container(&fixture, "sleep 60");
        let refused = recover(home.path(), &running).unwrap_err();
        assert!(refused.cause.contains("cannot verify"), "{refused:?}");
        docker(&["rm", "-f", &running]);
    }
}
