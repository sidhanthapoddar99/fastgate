//! A target's test database while the target runs: one session, which the first launch that needs
//! a copy opens, and a fresh copy for each launch, dropped once every process of the launch ended.

use super::{Copy, Databases, Session};
use crate::contract::RunCtx;
use fastgate_base::env::LaunchEnv;
use fastgate_diag::{Diagnostic, codes};
use fastgate_exec::process::owned;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

pub struct TargetDatabase<'p> {
    name: &'p str,
    by: Option<&'p dyn Databases>,
    target: &'p str,
    /// What the target's launches start from, which the copies' hooks start from too.
    env: LaunchEnv,
    deadline: Instant,
    session: OnceLock<fastgate_diag::Result<Arc<dyn Session>>>,
    /// Set once a copy could not be dropped even when asked again: its reservation may hold the
    /// server's room, so a later launch would wait for room until the deadline.
    stranded: AtomicBool,
}

impl<'p> TargetDatabase<'p> {
    /// The database of the target that `ctx` runs, when it names one, served by `by`. Its session
    /// waits for room on the server until `deadline`.
    pub fn of(ctx: &RunCtx<'p>, by: Option<&'p dyn Databases>, deadline: Instant) -> Option<Self> {
        let env = ctx.launcher.launch_env();
        Self::named(
            (ctx.target, ctx.run.database.as_deref()?, env),
            by,
            deadline,
        )
    }

    /// The database `name` of `target`, whose launches start from `env`.
    pub fn named(
        (target, name, env): (&'p str, &'p str, LaunchEnv),
        by: Option<&'p dyn Databases>,
        deadline: Instant,
    ) -> Option<Self> {
        Some(Self {
            name,
            by,
            target,
            env,
            deadline,
            session: OnceLock::new(),
            stranded: AtomicBool::new(false),
        })
    }

    /// The target's session, or why it has none. The launches that start while the first one
    /// opens it wait for it, and none opens a second one after a failure.
    pub fn session(&self) -> Result<&dyn Session, &Diagnostic> {
        let opened = self.session.get_or_init(|| {
            let _open = fastgate_base::trace::target_span("database", self.target);
            let by = self.by.ok_or_else(|| {
                Diagnostic::error(&codes::cli::INTERNAL, "this run serves no test database")
            })?;
            by.open(self.name, &self.env, self.deadline)
        });
        opened.as_deref().map_err(|why| &**why)
    }

    /// A fresh copy for the launch `label` alone.
    pub fn copy(&self, label: &str) -> fastgate_diag::Result<Copy> {
        if self.stranded.load(Ordering::Acquire) {
            let why = "an earlier copy of the target's database could not be dropped, so its \
                session gives no more copies";
            return Err(Diagnostic::error(&codes::run::CANNOT_START, why).boxed());
        }
        self.session().map_err(|why| why.clone())?.copy(label)
    }

    /// Drops `copy` once its launch `retired`, every process of it seen to end, and says what
    /// could not be dropped. A copy whose launch may still run is left to the session's end.
    pub fn drop(&self, copy: &Copy, retired: bool) -> Option<Diagnostic> {
        let session = self.session.get()?.as_deref().ok()?;
        if !retired {
            return None;
        }
        // The launch has ended, so a second try is as safe as the first; one that fails again
        // stops the session's copies. The first failure is told either way, so no pass rests on it.
        let failed = *session.drop(copy).err()?;
        if session.drop(copy).is_err() {
            self.stranded.store(true, Ordering::Release);
        }
        Some(failed)
    }

    /// Ends the session once the last launch has ended. A launch that could not be seen to end may
    /// still use its copy, so the session then stays for a later collection.
    pub fn close(&self) -> Vec<Diagnostic> {
        match self.session.get() {
            Some(Ok(session)) if !owned::launches_blocked() => session.close(),
            _ => Vec::new(),
        }
    }
}

/// Runs `launch` on a fresh copy of `database` made for it alone, when the target has a database,
/// and on none otherwise. The copy is dropped once `retired` proves that every process of the
/// launch ended, and the second value is what the drop could not do. A copy is never handed to a
/// second launch.
pub fn on_copy<T>(
    database: Option<&TargetDatabase<'_>>,
    label: &str,
    launch: impl FnOnce(Option<&Copy>) -> fastgate_diag::Result<T>,
    retired: impl FnOnce() -> bool,
) -> (fastgate_diag::Result<T>, Option<Diagnostic>) {
    let Some(database) = database else {
        return (launch(None), None);
    };
    let copy = match database.copy(label) {
        Ok(copy) => copy,
        Err(why) => return (Err(why), None),
    };
    let ended = launch(Some(&copy));
    let dropped = database.drop(&copy, retired());
    (ended, dropped)
}
