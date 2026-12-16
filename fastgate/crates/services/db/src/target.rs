//! A session inside a run that is admitted already: the run's worker opens it for one target, makes
//! and drops each case's copy itself, and ends it while the run goes on.
//!
//! The run's own share pays for it, so the queue is not asked again. Its connections are reserved
//! for one case at a time, so it never holds more of the server than its cases use, and a full
//! server makes a case wait instead of failing the run.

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

/// What only the process that opened the session holds. Its run file does not name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Within {
    /// The target's own variables, which its cases and the copies' hooks see.
    pub env: BTreeMap<String, String>,
    /// How long to wait for room on the server.
    pub until: Instant,
}

/// One target's open session.
#[derive(Debug)]
pub struct Target {
    file: RunFile,
    session: Mutex<Option<Session>>,
}

impl Target {
    /// Opens the session under `lease`, the run's own, and builds the template when it is missing.
    /// If the template fails and cleanup itself fails, give the caller the
    /// still-open session so it can retry after a stop has retired the children.
    pub fn open(
        db_dir: &Path,
        db: &Database,
        (lease, maintenance): (&Lease, BorrowerMaintenance),
        env: BTreeMap<String, String>,
        until: Instant,
        unfinished: impl FnOnce(Self),
    ) -> fastgate_diag::Result<Self> {
        let within = Within { env, until };
        let target = |session: Session| Self {
            file: session.file.clone(),
            session: Mutex::new(Some(session)),
        };
        let cleanup = |session| {
            let failed = target(session);
            if !failed.close().is_empty() {
                unfinished(failed);
            }
        };
        Session::within(db_dir, db, (lease, maintenance), within, cleanup).map(target)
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
        let mut open = lock(&self.session);
        let failures = open
            .as_ref()
            .map_or_else(Vec::new, |session| session.end().failures);
        if failures.is_empty() {
            *open = None;
        }
        failures
    }
}
