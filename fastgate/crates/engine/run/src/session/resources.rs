//! Resource endpoints exist only during the consuming test launch.
mod background;
mod worker;
use super::{
    Request, StopReason, faulted,
    target::{In, Leaf, Outcome},
};
use background::Server;
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_resources::{Journal, Owner};
use worker::Worker;

use crate::verdict_cache::Run;
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::Session;
use fastgate_workspace::config::RunKind;
use std::{sync::Arc, time::Instant};

pub trait ResourceGrant: Journal + Sync {
    fn owner(&self, engine: &str) -> Result<Owner, String>;
    fn probe_check(&self) -> Result<crate::machine::WorkCheck, String>;
    fn cancelled(&self) -> bool;
    fn scratch(&self, _path: &std::path::Path) -> Result<(), String> {
        Ok(())
    }
}

fn diagnostic(t: &In<'_>, why: String) -> Diagnostic {
    Diagnostic::error(
        &CANNOT_START,
        format!(
            "target {} needs resources {}: {why}",
            t.name,
            t.run.resources.join(", ")
        ),
    )
}

pub(super) fn blocked(t: &In<'_>, why: String) -> Leaf {
    Leaf::blocked(faulted(
        t.name,
        t.dir.path().join(format!("{}.log", t.name)),
        diagnostic(t, why),
    ))
}

pub(super) struct Workers {
    servers: Vec<Server>,
    folders: Vec<tempfile::TempDir>,
    pub(super) exports: std::collections::BTreeMap<String, String>,
    pub(super) until: Instant,
    capture: Arc<Session>,
}

impl Workers {
    fn retire(mut self) -> Vec<String> {
        let mut faults = Vec::new();
        let retired_at = Instant::now();
        for server in &self.servers {
            server.request_stop();
        }
        for server in self.servers.iter_mut().rev() {
            if let Err(why) = server.join(retired_at) {
                faults.push(why);
            }
        }
        let (retired, why) = crate::process::finish_case_group();
        if retired != fastgate_exec::process::Retire::Clean || why.is_some() {
            faults.push(why.unwrap_or_else(|| "resource worker left a process running".into()));
        }
        for dir in self.folders.into_iter().rev() {
            if dir.close().is_err() {
                faults.push("could not remove private resource files".into());
            }
        }
        faults
    }

    pub(super) fn close(self, t: &In<'_>, mut leaf: Leaf) -> Leaf {
        for why in self.retire() {
            leaf.report.diagnostics.push(diagnostic(t, why));
            // A red test still disproves a previous pass when cleanup also fails.
            if leaf.report.status != crate::TargetStatus::Failed {
                leaf.report.status = crate::TargetStatus::NotRun;
            }
            leaf.retired = false;
            leaf.outcome = Outcome::Failed(StopReason::CouldNotRun);
        }
        leaf
    }
}

pub(super) fn prepare(
    req: &Request<'_>,
    t: &In<'_>,
    cache: Option<&Run<'_>>,
) -> Result<Option<Workers>, String> {
    if t.run.resources.is_empty() {
        return Ok(None);
    }
    if !matches!(t.run.kind, RunKind::Command { .. }) {
        return Err("resource requires an ordinary command".into());
    }
    if t.filter
        .is_some_and(|f| !f.matches(&crate::command::CommandRunner::whole(t.name)))
    {
        return Ok(None);
    }
    let (loaded, grant) = req
        .languages
        .resources
        .ok_or("resource grant unavailable")?;
    if grant.cancelled() {
        return Err("resource acquisition cancelled".into());
    }
    let until = Instant::now()
        .checked_add(t.run.timeout)
        .ok_or("resource deadline overflow")?;
    let capture = Session::under(t.slice, |p| grant.scratch(p))
        .map_err(|_| "cannot supervise resource commands")?;
    // The run already owns its scratch. The lease separately tracks capture
    // scratch for process recovery, without replacing the run's owner.
    let mut workers = Workers {
        exports: Default::default(),
        until,
        folders: Vec::new(),
        capture: Arc::new(capture),
        servers: Vec::new(),
    };
    let batch = Batch {
        loaded,
        grant,
        until,
        scratch: req.scratch,
    };
    if let Err(why) = batch.launch(t, cache, &mut workers) {
        let mut faults = vec![why];
        faults.extend(workers.retire());
        return Err(faults.join(". "));
    }
    Ok(Some(workers))
}

struct Batch<'a> {
    loaded: &'a fastgate_workspace::config::Loaded,
    grant: &'a dyn ResourceGrant,
    until: Instant,
    scratch: &'a fastgate_exec::scratch::Scratch,
}

impl Batch<'_> {
    fn launch(
        &self,
        t: &In<'_>,
        cache: Option<&Run<'_>>,
        workers: &mut Workers,
    ) -> Result<(), String> {
        for name in &t.run.resources {
            let spec = &self.loaded.project.resource[name].value;
            if !spec.supervised() {
                return Err("resource launch is not yet supported".into());
            }
            let folder = self
                .scratch
                .producer()
                .map_err(|_| "cannot claim resource scratch")?;
            let dir = Claimed::claim(&folder.path().join("data"))?;
            workers.folders.push(folder);
            let mut worker = Worker {
                servers: &mut workers.servers,
                root: &self.loaded.root,
                grant: self.grant,
                capture: &workers.capture,
                until: self.until,
                dir: &dir,
            };
            worker.start(
                spec,
                cache
                    .map(|c| c.launch_identity(t.name, name))
                    .transpose()?
                    .flatten(),
                &mut workers.exports,
                t,
            )?;
        }
        self.check_bindings(t, workers)?;
        if workers.servers.iter().any(Server::ended) || self.grant.cancelled() {
            return Err("resource startup interrupted".into());
        }
        if Instant::now() >= self.until {
            return Err("resource setup exceeded the test deadline".into());
        }
        Ok(())
    }

    fn check_bindings(&self, t: &In<'_>, workers: &Workers) -> Result<(), String> {
        if let Some(db) = t.run.database.as_ref() {
            let database = self
                .loaded
                .project
                .database
                .get(db)
                .ok_or("missing database binding")?;
            let urls = self
                .loaded
                .project
                .target
                .get(t.name)
                .and_then(|def| def.value.worker_urls_env.as_ref());
            if workers.exports.iter().any(|(key, value)| {
                broker_conflict(
                    key,
                    value,
                    &database.value.env,
                    urls.map(|v| v.value.as_str()),
                )
            }) {
                return Err("resource output collides with a database binding".into());
            }
        }
        Ok(())
    }
}

fn broker_conflict(
    key: &str,
    value: &str,
    env: &std::collections::BTreeMap<String, String>,
    urls: Option<&str>,
) -> bool {
    fastgate_base::env::leads_to_database(&key.to_ascii_uppercase(), value)
        || env.keys().any(|k| key.eq_ignore_ascii_case(k))
        || urls.is_some_and(|k| key.eq_ignore_ascii_case(k))
}

#[test]
fn resource_exports_cannot_override_broker_settings() {
    let env = [("DB_PATH".into(), "owned".into())].into();
    for key in ["DATABASE_URL", "pgservicefile", "db_path", "WORKER_URLS"] {
        assert!(broker_conflict(key, "other", &env, Some("worker_urls")));
    }
    assert!(!broker_conflict(
        "MAIL_PORT",
        "1234",
        &env,
        Some("worker_urls")
    ));
}
