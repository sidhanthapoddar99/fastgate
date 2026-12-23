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
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
    pub stranded: Stranded,
}

/// Set once a copy of the session could not be cleaned up even when asked again: its reservation
/// may hold the server's room, so the session gives no more copies, and a copy that waits for room
/// stops waiting at once. Every clone of the session's run file shares it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Stranded(Arc<AtomicBool>);

impl PartialEq for Stranded {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Stranded {}

impl Stranded {
    pub(crate) fn set(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn is_set(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Why a session whose copy was stranded gives no more copies.
pub(crate) fn no_more_copies() -> Box<Diagnostic> {
    let why = "an earlier copy of the target's database could not be dropped, so its session \
        gives no more copies";
    Diagnostic::error(&fastgate_diag::codes::run::CANNOT_START, why).boxed()
}

/// How long a session's close may wait for the broker's places past its target's deadline.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// One target's open session.
pub struct Target {
    file: RunFile,
    session: Mutex<State>,
    shards: Mutex<crate::refusals::Shards>,
    /// The causes of the faults told so far.
    told: Mutex<BTreeSet<String>>,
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
            Within {
                env,
                until,
                stranded: Stranded::default(),
            },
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
        let until = Some(within.until);
        crate::server::admin::within(until, || {
            Self::start_within(db_dir, db, share, within, workers, setup, unfinished)
        })
    }

    fn start_within<T>(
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
            shards: Mutex::default(),
            told: Mutex::default(),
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
        crate::server::admin::within(self.until(), || self.copy_within(case))
    }

    fn copy_within(&self, case: &str) -> fastgate_diag::Result<(String, Bound)> {
        if self.stranded() {
            return Err(no_more_copies());
        }
        let owner = std::process::id();
        let opened = lifecycle::open(&self.file, Some(case), By::Handout, owner)?;
        lock(&self.shards).add(&opened.lease.name, opened.lease.shard);
        let (name, mut bound) = (opened.lease.name, opened.bound);
        let own = [(env::DB_COPY_ENV, &name), (env::DB_RUN_ENV, &self.file.run)];
        bound
            .set
            .extend(own.map(|(key, value)| (key.to_owned(), value.clone())));
        Ok((name, bound))
    }

    /// Drops the copy `name`, whose case has ended with every process of it. The case has ended,
    /// so a second try is as safe as the first; one that fails again strands the copy, and the
    /// session gives no more. The first failure is told either way, so no pass rests on it.
    pub fn drop(&self, name: &str) -> fastgate_diag::Result<()> {
        let drop = || handout::drop_in(&self.file, name, std::process::id(), None);
        crate::server::admin::within(self.until(), || {
            match lifecycle::once_more(&self.file, drop(), drop) {
                Some((first, _)) => {
                    lock(&self.told).insert(first.cause.clone());
                    Err(first)
                }
                None => Ok(()),
            }
        })
    }

    /// Which of the failed `launches` the server refused a connection while it ran: the index of
    /// each, whose limit it met and the server's line. It reads the server's log, so a caller asks
    /// only when a case failed.
    pub fn refused(
        &self,
        launches: &[crate::refusals::Launch<'_>],
    ) -> Vec<(usize, crate::refusals::Limit, String)> {
        crate::refusals::refused(&self.file, &lock(&self.shards), launches)
    }

    /// The run file of the session, for a live test that stands in for other runs.
    #[cfg(feature = "test-fixtures")]
    pub(crate) fn run_file(&self) -> &RunFile {
        &self.file
    }

    /// The deadline of the target the session is for, which every wait of its work ends at.
    fn until(&self) -> Option<Instant> {
        self.file.within.as_ref().map(|within| within.until)
    }

    fn stranded(&self) -> bool {
        self.file
            .within
            .as_ref()
            .is_some_and(|within| within.stranded.is_set())
    }

    /// Ends the session once every case has ended, with the copies that are left, and says what
    /// could not be ended. A later call waits for the first. It does nothing after a full end and
    /// ends the rest after a failure, because a stop can kill the `docker` that the first one asked.
    /// Its waits end at the target's deadline, or [`CLOSE_WAIT`] from now when that is later,
    /// because a target that ran to its deadline must still be cleaned up; `db gc` ends what a
    /// close could not.
    pub fn close(&self) -> Vec<Diagnostic> {
        let until = self
            .until()
            .map(|until| until.max(Instant::now() + CLOSE_WAIT));
        crate::server::admin::within(until, || self.close_within())
    }

    /// Those of `faults` that were not told before, which counts them as told.
    pub(crate) fn news(&self, mut faults: Vec<Diagnostic>) -> Vec<Diagnostic> {
        let mut told = lock(&self.told);
        faults.retain(|fault| told.insert(fault.cause.clone()));
        faults
    }

    fn close_within(&self) -> Vec<Diagnostic> {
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
            for failure in self.news(self.close()) {
                eprintln!("database cleanup failed: {}", failure.cause);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy that could not be dropped is told by its case, and the close meets it again.
    #[test]
    fn a_fault_that_was_told_is_not_told_again() {
        let dir = tempfile::tempdir().expect("dir");
        let target = Target {
            file: RunFile::fixture(dir.path()),
            session: Mutex::new(State::Closed),
            shards: Mutex::default(),
            told: Mutex::default(),
        };
        let fault = |cause: &str| {
            Diagnostic::error(&fastgate_diag::codes::db::DROP_FAILED, cause.to_owned())
        };
        let dropped = target.drop("no such copy").expect_err("nothing to drop");
        let again = target.news(vec![*dropped, fault("another")]);
        assert_eq!(again.len(), 1, "{again:?}");
        assert_eq!(again[0].cause, "another");
        assert!(target.news(again).is_empty());
    }
}
