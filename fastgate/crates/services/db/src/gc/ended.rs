//! Close the sessions a run's own worker left. A worker closes its session when it ends, but one
//! that is killed first cannot, so the process that started it does, once the worker is gone.
use super::*;
use fastgate_queue::Lease;
use std::collections::{BTreeMap, BTreeSet};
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
    let queue = Borrowers::new(lease.store(), maintain);
    let mut report = Report::default();
    let proof = || lease.prove_worker_ended();
    if let Err(e) = finish(db_dir, lease.run(), queue, proof, &mut report) {
        report.failed("database sessions", *e);
    }
    report.errors
}

/// Closes the sessions of `run`. `proof` is asked for once, before the first one, and fails while
/// a process of the run may still use its session.
fn finish(
    db_dir: &Path,
    run: &RunId,
    queue: Borrowers<'_>,
    proof: impl FnOnce() -> fastgate_diag::Result<()>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let mut proof = Some(proof);
    for identity in crate::status::server_folders(db_dir)? {
        let dir = db_dir.join(&identity);
        if sessions_of(&dir, run)?.is_empty() {
            continue;
        }
        if let Some(proof) = proof.take() {
            proof()?;
        }
        if let Err(e) = finish_on(db_dir, &dir, &identity, run, queue.returned(run), report) {
            report.failed(&format!("server {identity}"), *e);
        }
    }
    Ok(())
}

/// The run files under `dir` that belong to `run`. One that cannot be read may be another run's,
/// which ends while this looks, so it is left to a collection, which reports it. A run whose end
/// was cut short can have two files, and is listed once.
fn sessions_of(dir: &Path, run: &RunId) -> fastgate_diag::Result<Vec<RunFile>> {
    let paths: Vec<PathBuf> = server::run_paths(dir)?.collect::<Result<_, _>>()?;
    let files: BTreeMap<String, RunFile> = (paths.iter())
        .filter_map(|path| RunFile::read(path).ok())
        .filter(|file| file.queue_run == *run)
        .map(|file| (file.run.clone(), file))
        .collect();
    Ok(files.into_values().collect())
}

fn finish_on(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    run: &RunId,
    queue: Borrowers<'_>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    // Held shared, as the worker held it, so nobody stops or replaces the server meanwhile.
    let _held = lock::acquire(&dir.join("lock"), Mode::Shared)
        .map_err(|e| server::state_error(dir, "locked", &e))?;
    // Read again under the lock, because a collection can have closed them meanwhile.
    let left = sessions_of(dir, run)?;
    if left.is_empty() {
        return Ok(());
    }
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
    for file in &left {
        record_close(file, queue, report);
    }
    let templates: BTreeSet<&str> = left.iter().map(|file| file.template.as_str()).collect();
    for shard in &record.shards {
        for template in &templates {
            if let Err(e) = drop_builds_of(shard, template, &password) {
                report.failed(&format!("the builds of {template}"), *e);
            }
        }
    }
    Ok(())
}

fn drop_builds_of(
    shard: &server::Shard,
    template: &str,
    password: &str,
) -> fastgate_diag::Result<()> {
    let mut mgmt =
        server::management(shard.port, password).map_err(|e| sql_error("reach the server", &e))?;
    crate::template::drop_ended_builds(&mut mgmt, template, password)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: &str = "0123456789ab";

    struct Left {
        home: tempfile::TempDir,
        store: fastgate_queue::Store,
        file: RunFile,
    }

    /// A server folder with one session's run file. It has no server record, so closing the
    /// session would fail and say so.
    fn left() -> Left {
        let home = tempfile::tempdir().expect("a folder");
        let dir = home.path().join(IDENTITY);
        let mut file = RunFile::fixture(home.path());
        file.identity = IDENTITY.into();
        file.cases_dir = dir.join("runs").join(&file.run);
        std::fs::create_dir_all(&file.cases_dir).expect("runs");
        std::fs::write(dir.join("password"), "secret").expect("password");
        file.write(&file.cases_dir.with_extension("json"))
            .expect("run file");
        let store = fastgate_queue::Store::at(&home.path().join("queue")).expect("store");
        Left { home, store, file }
    }

    fn close(
        left: &Left,
        run: &RunId,
        proof: impl FnOnce() -> fastgate_diag::Result<()>,
    ) -> Vec<String> {
        let queue = Borrowers::new(&left.store, |_, _| Ok(()));
        let mut report = Report::default();
        if let Err(e) = finish(left.home.path(), run, queue, proof, &mut report) {
            report.failed("sessions", *e);
        }
        report.not_collected
    }

    #[test]
    fn a_session_whose_worker_may_live_is_left_as_it_is() {
        let left = left();
        let path = left.file.cases_dir.with_extension("json");
        let before = std::fs::read(&path).expect("run file");
        let alive =
            || Err(Diagnostic::error(&fastgate_diag::codes::db::BAD_STATE, "it lives").boxed());
        assert_eq!(
            close(&left, &left.file.queue_run, alive),
            ["sessions: it lives"]
        );
        assert_eq!(std::fs::read(&path).expect("run file"), before);
        assert!(!left.file.closing_path().exists());
    }

    #[test]
    fn another_runs_session_is_not_looked_at() {
        let left = left();
        let other = RunId::new("another-run").expect("run ID");
        let failures = close(&left, &other, || panic!("no session of this run is left"));
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn a_session_that_was_closed_meanwhile_is_no_failure() {
        let left = left();
        let path = left.file.cases_dir.with_extension("json");
        let failures = close(&left, &left.file.queue_run, || {
            std::fs::remove_file(&path).expect("closed by a collection");
            Ok(())
        });
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!left.file.closing_path().exists());
    }

    #[test]
    fn a_session_with_two_files_is_closed_once() {
        let left = left();
        left.file.write(&left.file.closing_path()).expect("closing");
        let dir = left.home.path().join(IDENTITY);
        let found = sessions_of(&dir, &left.file.queue_run).expect("read");
        assert_eq!(found.len(), 1);
    }
}
