//! The project's databases as the targets of one run use them: the worker that runs a target opens
//! one session inside its own share of the machine.

use super::resolve;
use crate::frame::spec::Failure;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_exec::process::owned;
use fastgate_queue::Lease;
use fastgate_run::database::{self, Copy, Session};
use fastgate_store::{Area, Home};
use fastgate_workspace::config::Loaded;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) struct Databases<'a> {
    loaded: &'a Loaded,
    home: &'a Home,
    lease: Option<&'a Lease>,
}

impl<'a> Databases<'a> {
    /// The databases of `loaded`. `lease` is the share of the run that may open them, and `None`
    /// where nothing but their state is asked.
    pub(crate) fn new(loaded: &'a Loaded, home: &'a Home, lease: Option<&'a Lease>) -> Self {
        Self {
            loaded,
            home,
            lease,
        }
    }

    fn named(&self, name: &str) -> fastgate_diag::Result<fastgate_db::Database> {
        let internal = || Diagnostic::error(&code::BAD_STATE, "the database could not be read");
        let first = |why: Failure| why.0.into_iter().next().unwrap_or_else(internal).boxed();
        resolve::database(self.loaded, name).map_err(first)
    }
}

impl database::Databases for Databases<'_> {
    fn state(&self, name: &str) -> Result<String, String> {
        let state = self
            .named(name)
            .and_then(|named| fastgate_db::state(&named));
        state.map_err(|why| {
            format!(
                "the state of the database `{name}` is unknown: {}",
                why.cause
            )
        })
    }

    fn open(
        &self,
        name: &str,
        env: &BTreeMap<String, String>,
        until: Instant,
    ) -> fastgate_diag::Result<Arc<dyn Session>> {
        let lease = self.lease.ok_or_else(|| {
            Diagnostic::error(
                &code::BAD_STATE,
                "only a run's worker opens a database session",
            )
        })?;
        let database = self.named(name)?;
        // A stopped worker never comes back to its target, so the stop ends the session.
        let opened = Arc::new(Mutex::new(None::<Arc<Open>>));
        let mut opening = lock(&opened);
        let stopped = Arc::clone(&opened);
        owned::at_stop(move || end(&stopped));
        let open = Arc::new(Open(fastgate_db::Target::open(
            &self.home.path(Area::Db),
            &database,
            (lease, super::maintain_borrower),
            env.clone(),
            until,
            |failed| {
                // The stop sweep may itself have killed the cleanup helper.
                if owned::stopping() {
                    *opening = Some(Arc::new(Open(failed)));
                }
            },
        )?));
        *opening = Some(Arc::clone(&open));
        Ok(open)
    }
}

fn end(opened: &Mutex<Option<Arc<Open>>>) {
    // An interrupted template build closes the session before releasing
    // this lock. Give that cleanup the worker's full shutdown grace.
    let until = Instant::now() + fastgate_queue::launch::GRACE;
    while Instant::now() < until {
        if let Ok(session) = opened.try_lock() {
            drop(session.as_ref().map(|session| session.close()));
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Open(fastgate_db::Target);

impl Session for Open {
    fn copy(&self, case: &str) -> fastgate_diag::Result<Copy> {
        let (name, bound) = self.0.copy(case)?;
        let text = |name: std::ffi::OsString| name.to_string_lossy().into_owned();
        Ok(Copy {
            name,
            set: bound.set,
            removed: bound.remove.into_iter().map(text).collect(),
        })
    }

    fn drop(&self, copy: &Copy) -> fastgate_diag::Result<()> {
        self.0.drop(&copy.name)
    }

    fn close(&self) -> Vec<Diagnostic> {
        self.0.close()
    }
}
