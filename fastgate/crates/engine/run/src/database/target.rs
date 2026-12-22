//! A target's test database while the target runs: one session, which the first launch that needs
//! a copy opens, and a fresh copy for each launch, dropped once every process of the launch ended.

use super::{Copy, Databases, Launched, Limit, Session};
use crate::contract::RunCtx;
use fastgate_base::env::LaunchEnv;
use fastgate_diag::{Diagnostic, codes};
use fastgate_exec::process::owned;
use fastgate_workspace::config::Run;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

pub struct TargetDatabase<'p> {
    name: &'p str,
    run: &'p Run,
    by: Option<&'p dyn Databases>,
    target: &'p str,
    /// What the target's launches start from, which the copies' hooks start from too.
    env: LaunchEnv,
    /// When the target's time is up, asked when the session opens: a target's clock may stand
    /// still until then.
    until: Box<dyn Fn() -> Instant + Send + Sync + 'p>,
    session: OnceLock<fastgate_diag::Result<Arc<dyn Session>>>,
    /// The launches whose case failed.
    failed: Mutex<Vec<Launched>>,
}

impl<'p> TargetDatabase<'p> {
    /// The database of the target that `ctx` runs, when it names one, served by `by`. Its session
    /// waits for room on the server until the moment `until` gives then.
    pub fn of(
        ctx: &RunCtx<'p>,
        by: Option<&'p dyn Databases>,
        until: impl Fn() -> Instant + Send + Sync + 'p,
    ) -> Option<Self> {
        let env = ctx.launcher.launch_env();
        Self::named((ctx.target, ctx.run, env), by, until)
    }

    /// The database of `target`, which `run` names, when it names one; its launches start from
    /// `env`.
    pub fn named(
        (target, run, env): (&'p str, &'p Run, LaunchEnv),
        by: Option<&'p dyn Databases>,
        until: impl Fn() -> Instant + Send + Sync + 'p,
    ) -> Option<Self> {
        Some(Self {
            name: run.database.as_deref()?,
            run,
            by,
            target,
            env,
            until: Box::new(until),
            session: OnceLock::new(),
            failed: Mutex::default(),
        })
    }

    /// Notes that the case of `launch` failed, so the end of the session asks the server whether it
    /// refused that launch's copy a connection while it ran, which a client that retries may never
    /// show.
    pub fn failed(&self, launch: Launched) {
        fastgate_base::sync::lock(&self.failed).push(launch);
    }

    /// The target's session, or why it has none. The launches that start while the first one
    /// opens it wait for it, and none opens a second one after a failure.
    pub fn session(&self) -> Result<&dyn Session, &Diagnostic> {
        let opened = self.session.get_or_init(|| {
            let _open = fastgate_base::trace::target_span("database", self.target);
            let by = self.by.ok_or_else(|| {
                Diagnostic::error(&codes::cli::INTERNAL, "this run serves no test database")
            })?;
            by.open(self.name, &self.env, (self.until)())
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
            .filter_map(|refused| {
                use crate::judge::connections::{Refusal, case_fault};
                let limit = match refused.limit {
                    Limit::Role => Refusal::Role,
                    Limit::Server => Refusal::Server,
                };
                case_fault(self.run, &refused.launch.case, &refused.line, limit)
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
/// second launch. A launch that `failed` says failed is noted with its copy and its time.
pub fn on_copy<T>(
    database: Option<&TargetDatabase<'_>>,
    label: &str,
    (launch, failed): (
        impl FnOnce(Option<&Copy>) -> fastgate_diag::Result<T>,
        impl FnOnce(&T) -> bool,
    ),
    retired: impl FnOnce() -> bool,
) -> (fastgate_diag::Result<T>, Option<Diagnostic>) {
    let Some(database) = database else {
        return (launch(None), None);
    };
    let copy = match database.copy(label) {
        Ok(copy) => copy,
        Err(why) => return (Err(why), None),
    };
    let from = SystemTime::now();
    let ended = launch(Some(&copy));
    if ended.as_ref().is_ok_and(failed) {
        let case = label.to_owned();
        let to = SystemTime::now();
        database.failed(Launched {
            copy: copy.name.clone(),
            case,
            from,
            to,
        });
    }
    let dropped = database.drop(&copy, retired());
    (ended, dropped)
}

/// A target's clock may stand still between its start and its first case, while it waits for its
/// turn to build, so the session gets the time that is left when it opens.
#[cfg(test)]
#[test]
fn a_session_gets_the_time_that_is_left_when_it_opens() {
    use fastgate_base::sync::lock;
    use fastgate_workspace::config::{Find, LoadOptions, load, migrate};
    struct Asked(Mutex<Vec<Instant>>);
    impl Databases for Asked {
        fn state(&self, _: &str) -> Result<String, String> {
            Err("no state".into())
        }
        fn open(
            &self,
            _: &str,
            _: &LaunchEnv,
            until: Instant,
        ) -> fastgate_diag::Result<Arc<dyn Session>> {
            lock(&self.0).push(until);
            Err(Diagnostic::error(&codes::cli::INTERNAL, "no server here").boxed())
        }
    }
    let dir = tempfile::tempdir().expect("a project");
    let file = dir.path().join("fastgate.toml");
    let text = "[boundary.suite]\npaths = ['**']\n[target.t]\nboundary = 'suite'\n\
                runner = 'command'\ncommand = ['true']\n";
    migrate::write_test_project(&file, text).expect("config");
    let loaded = load(&LoadOptions::files_only(Find::File(file))).expect("loads");
    let mut run = loaded.config.runs["t"].clone();
    run.database = Some("main".into());
    let asked = Asked(Mutex::default());
    let started = Instant::now();
    let clock = Mutex::new(started);
    let target = ("t", &run, LaunchEnv::default());
    let database = TargetDatabase::named(target, Some(&asked), || *lock(&clock)).expect("one");
    let later = started + std::time::Duration::from_secs(60);
    *lock(&clock) = later;
    assert!(database.session().is_err());
    assert_eq!(*lock(&asked.0), [later]);
}
