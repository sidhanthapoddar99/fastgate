//! Resource endpoints exist only during the consuming test launch.
mod background;
mod cases;
pub(crate) use cases::Cases;
mod cleanup;
mod copies;
mod fault;
mod prepare;
mod proof;
mod shared;
pub use cleanup::recover_resource;
pub use fault::ResourceFault;
pub(super) use fault::blocked;
use fault::{append, diagnostic};
pub(super) use shared::Serial;
pub use shared::{RunServices, SharedRequest, SharedTicket, order as resource_order};
mod warm;
mod worker;
use super::{
    Request, StopReason,
    target::{In, Leaf, Outcome},
};
use background::Server;
use fastgate_resources::{Journal, Owner};
use worker::Worker;

use crate::process::redact::Redactor;
use crate::verdict_cache::Run;
use fastgate_base::fs::{claimed::Claimed, erase};
use fastgate_exec::process::capture::Session;
use fastgate_workspace::config::RunKind;
use std::{cell::RefCell, sync::Arc, time::Instant};

/// An exclusive service registration. Only its holder may add a new pin
/// or begin release. Retiring workers can still return their own pins.
pub trait GenerationGuard: Journal {
    fn owner(&self) -> &Owner;
    fn initial(&self) -> Option<&fastgate_resources::Entry>;
    fn pinned(&self) -> Result<bool, String>;
    fn drain(&self, scope: Option<String>) -> Result<fastgate_resources::Entry, String>;
    fn checked(&self, scope: &str) -> Result<(), String>;
    fn wait_for_pins(
        self: Box<Self>,
        until: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String>;
    fn pin(&self, receipt: &str) -> Result<(), String>;
}

pub trait ResourceGrant: Journal + Sync {
    fn kept(
        &self,
        _name: &str,
        _cost: u64,
    ) -> Result<Option<Box<dyn GenerationGuard + '_>>, String> {
        Err("a prepared service needs its own registration".into())
    }
    fn wait_kept(
        &self,
        _name: &str,
        _cost: u64,
        _until: Instant,
        _cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        Err("generation owner unavailable".into())
    }
    fn request(&self, _: std::time::Duration) -> Result<(), ResourceFault> {
        Ok(())
    }
    fn remote(&self) -> bool {
        false
    }
    fn slots(&self) -> usize {
        0
    }
    fn borrowed(&self, _: &str) -> Option<&SharedTicket> {
        None
    }
    fn owner(&self, engine: &str) -> Result<Owner, String>;
    fn repository(&self, root: &std::path::Path) -> Option<&(std::path::PathBuf, String)>;
    fn project(&self) -> &fastgate_store::ProjectId;
    fn home(&self) -> &std::path::Path;
    fn runner_memory(&self) -> Result<u64, String>;
    fn probe_check(&self) -> Result<crate::machine::WorkCheck, String>;
    fn cancelled(&self) -> bool;
    fn scratch(&self, _path: &std::path::Path) -> Result<(), String> {
        Ok(())
    }
}

pub(super) struct Workers {
    pub(super) loss: Vec<Arc<std::sync::atomic::AtomicBool>>,
    uncertain: Arc<std::sync::atomic::AtomicBool>,
    servers: Vec<Server>,
    deferred: Vec<(String, Option<String>)>,
    retirement: std::sync::Mutex<cases::Retirement>,
    held: Vec<fastgate_resources::Entry>,
    folders: Vec<(tempfile::TempDir, Claimed)>,
    pub(super) secrets: Vec<String>,
    /// Hides what the resources published, also after the test took it.
    published: RefCell<Redactor>,
    pub(super) exports: std::collections::BTreeMap<String, String>,
    pub(super) until: Instant,
    capture: Arc<Session>,
}

fn remove_private(folder: &Claimed) -> Result<(), String> {
    let id = folder.identity();
    let path = folder.path();
    let result = if erase::CLAIMED_TREE {
        erase::claimed(path, id)
    } else {
        Claimed::reopen_claim(path, id)?;
        erase::whole(path)
    };
    result.map_err(|_| "cannot remove the claimed private folder".into())
}

impl Workers {
    fn new(capture: Session, until: Instant) -> Self {
        Self::with_capture(Arc::new(capture), until)
    }

    fn with_capture(capture: Arc<Session>, until: Instant) -> Self {
        Self {
            uncertain: Default::default(),
            loss: Vec::new(),
            secrets: Vec::new(),
            published: RefCell::default(),
            exports: Default::default(),
            held: Vec::new(),
            until,
            folders: Vec::new(),
            capture,
            deferred: Vec::new(),
            retirement: Default::default(),
            servers: Vec::new(),
        }
    }

    fn retire_for_run(
        self,
        req: &Request<'_>,
        grant: Option<&dyn ResourceGrant>,
        gone: bool,
    ) -> Vec<ResourceFault> {
        let uncertain = self.uncertain.clone();
        let faults = self.retire(grant, gone);
        if !gone || uncertain.load(std::sync::atomic::Ordering::Acquire) {
            req.scratch.retain_for_recovery();
        }
        faults
    }

    /// Hides the secrets among `values` from now on.
    fn remember<'a>(&self, values: impl IntoIterator<Item = (&'a str, &'a str)>) {
        let known = self.published.take();
        self.published.replace(known.with_vars(values));
    }

    /// Why a server that ended by itself no longer serves, when there is one.
    fn lost(&self) -> Option<ResourceFault> {
        let ended = self.servers.iter().find(|server| server.ended())?;
        Some(ended.fault().hide(&self.published.borrow()))
    }

    fn retire(self, grant: Option<&dyn ResourceGrant>, borrower_gone: bool) -> Vec<ResourceFault> {
        self.finish(grant, borrower_gone, true)
    }

    fn finish(
        mut self,
        grant: Option<&dyn ResourceGrant>,
        borrower_gone: bool,
        case: bool,
    ) -> Vec<ResourceFault> {
        let mut state = std::mem::take(&mut *fastgate_base::sync::lock(&self.retirement));
        self.folders.append(&mut state.folders);
        if state.setup_uncertain {
            self.uncertain
                .store(true, std::sync::atomic::Ordering::Release);
        }
        let mut faults = state.startup;
        faults.append(&mut state.faults);
        let retired_at = Instant::now();
        // Every server is asked before the first is waited for.
        let live: Vec<bool> = self.servers.iter().map(Server::request_stop).collect();
        for (server, live) in self.servers.iter_mut().zip(live).rev() {
            faults.extend(server.join(retired_at, live).err());
        }
        let (retired, why) = if case {
            crate::process::finish_case_group()
        } else {
            (fastgate_exec::process::Retire::Clean, None)
        };
        if retired != fastgate_exec::process::Retire::Clean || why.is_some() {
            let why = why.unwrap_or_else(|| "resource worker left a process running".into());
            faults.push(why.into());
        } else if borrower_gone
            && !self.uncertain.load(std::sync::atomic::Ordering::Acquire)
            && let Some(grant) = grant
        {
            for entry in self.held.iter().rev() {
                if let Err(why) = cleanup::retire(grant, entry, &self.capture) {
                    faults.push(why.within(|why| format!("{} remains charged: {why}", entry.name)));
                }
            }
        } else if !self.held.is_empty() {
            faults.push("cleanup awaits verified borrower retirement".into());
        }
        for (dir, data) in self.folders.into_iter().rev() {
            // Disarm recursive removal. Only the acquired data tree may
            // be cleared. Leave a replaced or occupied parent for recovery.
            let wrapper = dir.keep();
            if !borrower_gone
                || retired == fastgate_exec::process::Retire::Unknown
                || self.uncertain.load(std::sync::atomic::Ordering::Acquire)
            {
                faults.push("private resource files await verified retirement".into());
                continue;
            }
            if remove_private(&data).is_err() || std::fs::remove_dir(wrapper).is_err() {
                faults.push("could not remove private resource files".into());
            }
        }
        faults
            .into_iter()
            .map(|fault| fault.hide(&self.published.borrow()))
            .collect()
    }

    pub(super) fn close(self, req: &Request<'_>, t: &In<'_>, mut leaf: Leaf) -> Leaf {
        let faults =
            self.retire_for_run(req, req.languages.resources.map(|(_, g)| g), leaf.retired);
        // Show the setup cause before the runner's missing-case report.
        for (index, why) in faults.into_iter().enumerate() {
            let (mut error, lines) = diagnostic(req, t, why);
            if let Err(why) = append(&leaf.report.log, &lines) {
                error
                    .notes
                    .push(format!("the log could not be written: {why}"));
            }
            if leaf.report.status == crate::TargetStatus::Failed {
                leaf.report.diagnostics.push(error);
            } else {
                leaf.report.diagnostics.insert(index, error);
            }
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
    serial: &mut Serial,
) -> Result<Option<Workers>, ResourceFault> {
    if t.run.resources.is_empty() {
        return Ok(None);
    }
    if matches!(t.run.kind, RunKind::Command { .. })
        && t.filter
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
    loaded.resource_shape(t.run)?;
    let count = loaded.copy_width(t.run);
    if count > 1
        && matches!(t.run.kind, RunKind::Suite(_))
        && (t.filter.is_some() || t.run.left_out().next().is_some())
    {
        return Err("pytest-xdist requires the full test selection".into());
    }
    let width = crate::width::leaf_width(&t.run.kind).min(t.case_width(req));
    if count > width {
        return Err(
            format!("{count} copies require at least {count} threads, granted {width}").into(),
        );
    }
    let until = Instant::now()
        .checked_add(t.run.timeout)
        .ok_or("resource deadline overflow")?;
    let capture = Session::under(t.slice, |p| grant.scratch(p))
        .map_err(|_| "cannot supervise resource commands")?;
    // The run already owns its scratch. The lease separately tracks capture
    // scratch for process recovery, without replacing the run's owner.
    let mut workers = Workers::new(capture, until);
    let stage = if count > 1 {
        let path = workers
            .capture
            .begin_staging()
            .map_err(|_| "cannot claim copy scratch")?;
        Some(Claimed::claim(&path.join("manifests"))?)
    } else {
        None
    };
    grant.request(t.run.timeout)?;
    let tickets = serial.acquire(req, t)?;
    let batch = Batch::new(req, t, loaded, grant, until);
    if let Err(why) = batch.launch(t, &tickets, cache, &mut workers, stage.as_ref()) {
        let why = why.hide(&workers.published.borrow());
        let cleanup = workers.retire_for_run(req, Some(grant), true);
        if !cleanup.is_empty() {
            serial.block_admission();
        }
        return Err(why.then(cleanup));
    }
    workers
        .loss
        .extend(workers.servers.iter().map(|s| s.ended.clone()));
    Ok(Some(workers))
}

struct Batch<'a> {
    checked: warm::Checks,
    check: Option<crate::machine::WorkCheck>,
    slice: fastgate_exec::process::capture::Parent<'a>,
    loaded: &'a fastgate_workspace::config::Loaded,
    grant: &'a dyn ResourceGrant,
    until: Instant,
    scratch: &'a fastgate_exec::scratch::Scratch,
}

impl<'a> Batch<'a> {
    fn new(
        req: &Request<'a>,
        t: &In<'a>,
        loaded: &'a fastgate_workspace::config::Loaded,
        grant: &'a dyn ResourceGrant,
        until: Instant,
    ) -> Self {
        Self {
            check: t.share.work_check(),
            slice: t.slice.into(),
            checked: Default::default(),
            loaded,
            grant,
            until,
            scratch: req.scratch,
        }
    }

    fn launch(
        &self,
        t: &In<'_>,
        tickets: &std::collections::BTreeMap<String, SharedTicket>,
        cache: Option<&Run<'_>>,
        workers: &mut Workers,
        stage: Option<&Claimed>,
    ) -> Result<(), ResourceFault> {
        for name in &t.run.resources {
            let spec = &self.loaded.project.resource[name].value;
            let verified = cache
                .map(|c| c.launch_identity(t.name, name))
                .transpose()?
                .flatten();
            if let Some(ticket) = self.grant.borrowed(name).or_else(|| tickets.get(name)) {
                self.receive(ticket, name, verified, workers)?;
                continue;
            }
            if spec.share == fastgate_workspace::config::keys::resource::Share::Run {
                return Err("missing shared resource ticket".into());
            }
            if t.run.kind.case_resources() {
                workers
                    .deferred
                    .push((name.clone(), verified.map(str::to_owned)));
            } else {
                self.start_private(name, t.name, verified, workers, stage)?;
            }
        }
        self.check_bindings(t.name, t.run, workers)?;
        self.check_ready(workers)
    }

    fn check_ready(&self, workers: &Workers) -> Result<(), ResourceFault> {
        // The deadline ends the servers too, so it is looked at before them.
        if Instant::now() >= self.until {
            return Err("resource setup exceeded the test deadline".into());
        }
        if let Some(fault) = workers.lost() {
            return Err(fault);
        }
        if self.grant.cancelled()
            || workers
                .loss
                .iter()
                .any(|v| v.load(std::sync::atomic::Ordering::Acquire))
        {
            return Err("resource startup interrupted".into());
        }
        Ok(())
    }

    fn start_private(
        &self,
        name: &str,
        label: &str,
        verified: Option<&str>,
        workers: &mut Workers,
        stage: Option<&Claimed>,
    ) -> Result<(), ResourceFault> {
        let spec = &self.loaded.project.resource[name].value;
        let check = self
            .check
            .as_ref()
            .ok_or("missing worker admission check")?;
        let warm = warm::acquire(
            self.loaded,
            self.grant,
            name,
            verified,
            self.until,
            None,
            warm::Scope {
                parent: self.slice,
                cases: Some((&self.checked, workers)),
            },
        )?;
        let mut copies = copies::Copies::new(spec.copy_count(), stage, &mut workers.exports)?;
        // A failed stop on another worker can still hold a slot.
        // Secure the entire batch before the first external effect.
        let claims = (0..spec.copy_count())
            .map(|index| {
                self.claim(
                    name,
                    workers.held.len() + index as usize,
                    &mut workers.folders,
                    &workers.capture,
                    warm.as_ref(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        copies.label = Some(label);
        copies.attach(warm);
        for (intent, dir) in claims {
            let mut worker = Worker {
                published: &workers.published,
                uncertain: &workers.uncertain,
                servers: &mut workers.servers,
                held: &mut workers.held,
                root: &self.loaded.root,
                file: self.loaded.resource_path(name),
                grant: self.grant,
                capture: &workers.capture,
                until: self.until,
                server_until: self.until,
                cancelled: None,
                dir: &dir,
            };
            worker.start(intent, spec, verified, &mut copies, check.clone())?;
        }
        workers.secrets.extend(copies.secrets());
        Ok(())
    }

    fn claim(
        &self,
        name: &str,
        held: usize,
        folders: &mut Vec<(tempfile::TempDir, Claimed)>,
        capture: &Session,
        warm: Option<&warm::Locked<'_>>,
    ) -> Result<(Option<cleanup::Intent<'_>>, Claimed), String> {
        if self.grant.cancelled() || Instant::now() >= self.until {
            return Err("resource reservation interrupted".into());
        }
        let intent = (warm.is_some() || !self.loaded.project.resource[name].value.supervised())
            .then(|| {
                // The coordinator acquires all shared services before private ones.
                // Recover private copies first even after a worker crash.
                let order = self.loaded.project.resource.len() + held;
                cleanup::Intent::new(self.grant, self.loaded, name, order, warm)
            })
            .transpose()?;
        let dir = match &intent {
            Some(intent) => intent.data.clone(),
            None => {
                let folder = capture
                    .resource_folder(self.scratch)
                    .map_err(|_| "cannot claim resource scratch")?;
                let dir = Claimed::claim(&folder.path().join("data"))?;
                folders.push((folder, dir.clone()));
                dir
            }
        };
        Ok((intent, dir))
    }
}
