//! Close the sessions a run's own worker left. A worker closes its session when it ends, but one
//! that is killed first cannot, so the process that started it does, once the worker is gone.
use super::*;
use fastgate_queue::Lease;
use std::path::PathBuf;

/// Called by the starter after its worker ended. A run that left no session reaches neither Docker
/// nor a server. The starter of a nested run holds no lease of its own and leaves this to the
/// starter that does, because processes of that run still live.
pub fn finish_sessions(
    db_dir: &Path,
    lease: &Lease,
    maintain: crate::BorrowerMaintenance,
) -> Vec<Diagnostic> {
    if lease.is_inherited() {
        return Vec::new();
    }
    let mut report = Report::default();
    if let Err(e) = finish(db_dir, lease, maintain, &mut report) {
        report.failed("database sessions", *e);
    }
    report.errors
}

fn finish(
    db_dir: &Path,
    lease: &Lease,
    maintain: crate::BorrowerMaintenance,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let mut proved = false;
    for identity in crate::status::server_folders(db_dir)? {
        let dir = db_dir.join(&identity);
        let left = sessions_of(&dir, lease.run())?;
        if left.is_empty() {
            continue;
        }
        if !proved {
            lease.prove_worker_ended()?;
            proved = true;
        }
        let queue = Borrowers::new(lease.store(), maintain).returned(lease.run());
        if let Err(e) = finish_on(db_dir, &dir, &identity, &left, queue, report) {
            report.failed(&format!("server {identity}"), *e);
        }
    }
    Ok(())
}

/// The run files under `dir` that belong to `run`. One that cannot be read may be another run's,
/// which ends while this looks, so it is left to a collection, which reports it.
fn sessions_of(dir: &Path, run: &RunId) -> fastgate_diag::Result<Vec<RunFile>> {
    let paths: Vec<PathBuf> = server::run_paths(dir)?.collect::<Result<_, _>>()?;
    Ok(paths
        .iter()
        .filter_map(|path| RunFile::read(path).ok())
        .filter(|file| file.queue_run == *run)
        .collect())
}

fn finish_on(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    left: &[RunFile],
    queue: Borrowers<'_>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    // Held shared, as the worker held it, so nobody stops or replaces the server meanwhile.
    let _held = lock::acquire(&dir.join("lock"), Mode::Shared)
        .map_err(|e| server::state_error(dir, "locked", &e))?;
    // Asked twice, because a second Ctrl-C also reaches the Docker client this starts.
    let found =
        server::found(db_dir, dir, identity).or_else(|_| server::found(db_dir, dir, identity))?;
    let Found::Ready(record, password) = found else {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::db::BAD_STATE,
            "a container of the test server is gone, so the ended run's session was not closed",
        )
        .note("The next run that uses this server repairs it, and so does `fastgate db gc`.")
        .boxed());
    };
    for file in left {
        record_close(file, queue, report);
        for shard in &record.shards {
            let mut mgmt = server::management(shard.port, &password)
                .map_err(|e| sql_error("reach the server", &e))?;
            crate::template::drop_ended_builds(&mut mgmt, &file.template, &password)?;
        }
    }
    Ok(())
}
