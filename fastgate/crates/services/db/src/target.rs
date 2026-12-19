//! A session inside a run that is admitted already: the run's worker opens it for one target, makes
//! and drops each case's copy itself, and ends it while the run goes on.
//!
//! The run's own share pays for it, so the queue is not asked again. Ordinary cases reserve
//! connections as they start. A controller and its workers hold their shards together until cleanup.

use crate::bind::Bound;
use crate::lease::By;
use crate::runfile::RunFile;
use crate::session::Session;
use crate::spec::Database;
use crate::{BorrowerMaintenance, handout, lifecycle};
use fastgate_base::{env, sync::lock};
use fastgate_diag::Diagnostic;
use fastgate_queue::Lease;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

#[path = "target_workers.rs"]
mod workers;

/// What only the process that opened the session holds. Its run file does not name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Within {
    /// What the target's launches start from, which the copies' hooks start from too.
    pub env: fastgate_base::env::LaunchEnv,
    /// How long to wait for room on the server.
    pub until: Instant,
}

/// One target's open session.
pub struct Target {
    file: RunFile,
    session: Mutex<State>,
}

/// Stop a worker server only after all SQL cleanup succeeded and its shared lock was released.
enum State {
    Open(Box<Session>),
    Stopping(crate::server::Record),
    Closed,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("run", &self.file.run)
            .finish_non_exhaustive()
    }
}

impl Target {
    /// Opens the session under `lease`, the run's own, and builds the template when it is missing.
    /// If the template fails and cleanup itself fails, give the caller the
    /// still-open session so it can retry after a stop has retired the children.
    pub fn open(
        db_dir: &Path,
        db: &Database,
        share: (&Lease, BorrowerMaintenance),
        env: fastgate_base::env::LaunchEnv,
        until: Instant,
        unfinished: impl FnOnce(Self),
    ) -> fastgate_diag::Result<Self> {
        Self::start(
            db_dir,
            db,
            share,
            Within { env, until },
            vec![],
            |_| Ok(()),
            unfinished,
        )
        .map(|(target, ())| target)
    }

    /// A failed template or a partially opened worker group leaves the same cleanup obligation.
    fn start<T>(
        db_dir: &Path,
        db: &Database,
        share: (&Lease, BorrowerMaintenance),
        within: Within,
        workers: Vec<String>,
        setup: impl FnOnce(&RunFile) -> fastgate_diag::Result<T>,
        unfinished: impl FnOnce(Self),
    ) -> fastgate_diag::Result<(Self, T)> {
        let target = |session: Session| Self {
            file: session.file.clone(),
            session: Mutex::new(State::Open(Box::new(session))),
        };
        let mut failed = None;
        let opened = Session::within(db_dir, db, share, within, workers, |session| {
            failed = Some(target(session));
        });
        let result = opened.and_then(|session| match setup(&session.file) {
            Ok(value) => Ok((target(session), value)),
            Err(error) => {
                failed = Some(target(session));
                Err(error)
            }
        });
        match (result, failed) {
            (Err(mut error), Some(failed)) => {
                let faults = failed.close();
                if !faults.is_empty() {
                    for fault in faults {
                        error.notes.push(format!("cleanup failed: {}", fault.cause));
                        error.notes.extend(fault.notes);
                    }
                    unfinished(failed);
                }
                Err(error)
            }
            (result, _) => result,
        }
    }

    /// A fresh copy for `case`: its name, and the variables that lead to it.
    pub fn copy(&self, case: &str) -> fastgate_diag::Result<(String, Bound)> {
        let owner = std::process::id();
        let opened = lifecycle::open(&self.file, Some(case), By::Handout, owner)?;
        let (name, mut bound) = (opened.lease.name, opened.bound);
        let own = [(env::DB_COPY_ENV, &name), (env::DB_RUN_ENV, &self.file.run)];
        bound
            .set
            .extend(own.map(|(key, value)| (key.to_owned(), value.clone())));
        Ok((name, bound))
    }

    /// Drops the copy `name`, whose case has ended with every process of it.
    pub fn drop(&self, name: &str) -> fastgate_diag::Result<()> {
        handout::drop_in(&self.file, name, std::process::id(), None)
    }

    /// Ends the session once every case has ended, with the copies that are left, and says what
    /// could not be ended. A later call waits for the first. It does nothing after a full end and
    /// ends the rest after a failure, because a stop can kill the `docker` that the first one asked.
    pub fn close(&self) -> Vec<Diagnostic> {
        let mut state = lock(&self.session);
        if let State::Open(session) = &*state {
            let failures = session.end().failures;
            if !failures.is_empty() {
                return failures;
            }
            *state = session
                .worker_record()
                .map_or(State::Closed, State::Stopping);
        }
        if let State::Stopping(record) = &*state {
            if let Err(why) = crate::gc::stop_workers(&self.file.server_dir(), record) {
                return vec![*why];
            }
            *state = State::Closed;
        }
        Vec::new()
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        // A launcher that lost control of a borrower cannot assume it exited.
        // Its starter recovers the registered fleet after verifying retirement.
        if !fastgate_exec::process::owned::launches_blocked() {
            for failure in self.close() {
                eprintln!("database cleanup failed: {}", failure.cause);
            }
        }
    }
}
