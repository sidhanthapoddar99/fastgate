//! A target's test database while the target runs: one session, which the first launch that needs
//! a copy opens, and a fresh copy for each launch, dropped once every process of the launch ended.

use super::{Copy, Databases, Session};
use crate::contract::RunCtx;
use fastgate_base::env::LaunchEnv;
use fastgate_diag::{Diagnostic, codes};
use fastgate_exec::process::owned;
use fastgate_workspace::config::Run;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

pub struct TargetDatabase<'p> {
    name: &'p str,
    run: &'p Run,
    by: Option<&'p dyn Databases>,
    target: &'p str,
    /// What the target's launches start from, which the copies' hooks start from too.
    env: LaunchEnv,
    deadline: Instant,
    session: OnceLock<fastgate_diag::Result<Arc<dyn Session>>>,
    /// The launches, by the label their copy was made for, whose case failed.
    failed: Mutex<BTreeSet<String>>,
}

impl<'p> TargetDatabase<'p> {
    /// The database of the target that `ctx` runs, when it names one, served by `by`. Its session
    /// waits for room on the server until `deadline`.
    pub fn of(ctx: &RunCtx<'p>, by: Option<&'p dyn Databases>, deadline: Instant) -> Option<Self> {
        let env = ctx.launcher.launch_env();
        Self::named((ctx.target, ctx.run, env), by, deadline)
    }

    /// The database of `target`, which `run` names, when it names one; its launches start from
    /// `env`.
    pub fn named(
        (target, run, env): (&'p str, &'p Run, LaunchEnv),
        by: Option<&'p dyn Databases>,
        deadline: Instant,
    ) -> Option<Self> {
        Some(Self {
            name: run.database.as_deref()?,
            run,
            by,
            target,
            env,
            deadline,
            session: OnceLock::new(),
            failed: Mutex::default(),
        })
    }

    /// Notes that the case of the launch `label` failed, so the end of the session asks the server
    /// whether it refused that case a connection, which a client that retries may never show.
    pub fn failed(&self, label: &str) {
        fastgate_base::sync::lock(&self.failed).insert(label.to_owned());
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

    /// A fresh copy for the launch `label` alone. A session whose copy could not be dropped gives
    /// no more, because its reservation may hold the server's room.
    pub fn copy(&self, label: &str) -> fastgate_diag::Result<Copy> {
        self.session().map_err(|why| why.clone())?.copy(label)
    }

    /// Drops `copy` once its launch `retired`, every process of it seen to end, and says what
    /// could not be dropped. A copy whose launch may still run is left to the session's end.
    pub fn drop(&self, copy: &Copy, retired: bool) -> Option<Diagnostic> {
        let session = self.session.get()?.as_deref().ok()?;
        if !retired {
            return None;
        }
        session.drop(copy).err().map(|why| *why)
    }

    /// Ends the session once the last launch has ended. A launch that could not be seen to end may
    /// still use its copy, so the session then stays for a later collection.
    /// With FG7022 for each failed case whose connection the server refused for the limit of its
    /// copy, because such a case did not get the connections it ran on. Asked only when a case
    /// failed, since it reads the server's log.
    pub fn close(&self) -> Vec<Diagnostic> {
        let Some(Ok(session)) = self.session.get() else {
            return Vec::new();
        };
        let failed = std::mem::take(&mut *fastgate_base::sync::lock(&self.failed));
        let refused = (!failed.is_empty()).then(|| session.refused(&failed));
        let mut faults: Vec<_> = refused
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(case, line)| {
                let role = crate::judge::connections::Refusal::Role;
                crate::judge::connections::case_fault(self.run, &case, &line, role)
            })
            .collect();
        if !owned::launches_blocked() {
            faults.extend(session.close());
        }
        faults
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
