//! Resource endpoints exist only during the consuming test launch.
mod background;
mod cases;
pub(crate) use cases::Cases;
mod cleanup;
mod copies;
mod fault;
#[cfg(all(test, unix))]
mod kept_folder;
mod prepare;
mod proof;
mod service;
mod shared;
pub use cleanup::{
    check_programs, end_inside, ends_with_its_service, forget_copy, is_lost, recover_resource,
};
pub use copies::copies_on;
pub use fault::ResourceFault;
pub(super) use fault::blocked;
pub use service::service_content;

pub(super) use shared::Serial;
pub use shared::{RunServices, SharedRequest, SharedTicket, order as resource_order};
mod warm;
mod worker;
use super::{Request, target::In};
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
    ) -> Result<(), ResourceFault>;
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
    /// Ends the older versions of a service that would stand where `_name` is to start now, inside
    /// `_capture`, and says how long it waited for runs that still used one. The wait ends at the
    /// given time, or when it is stopped.
    fn end_older(
        &self,
        _name: &str,
        _capture: &Arc<Session>,
        _limits: (Instant, &dyn Fn() -> bool),
    ) -> Result<std::time::Duration, ResourceFault> {
        Ok(std::time::Duration::ZERO)
    }
    fn request(&self, _: std::time::Duration) -> Result<(), ResourceFault> {
        Ok(())
    }
    fn remote(&self) -> bool {
        false
    }
    fn pool_copies(&self, _: &str) -> Option<u32> {
        None
    }
    /// How many cases of one target may each hold services of their own at once.
    fn case_copies(&self) -> u32 {
        1
    }
    /// The bytes that the run's services and private copies may hold together, its pools aside.
    fn memory(&self) -> u64 {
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
    /// The check for a command that ends a service.
    fn stop_check(&self) -> Result<crate::machine::WorkCheck, String> {
        self.probe_check()
    }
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
    /// The services that give each test a copy of its own.
    shelves: Vec<Arc<service::Shelf>>,
    /// What the group's log says of its tests' waits.
    waits: Vec<String>,
    retirement: std::sync::Mutex<cases::Retirement>,
    held: Vec<fastgate_resources::Entry>,
    folders: Vec<(tempfile::TempDir, Claimed)>,
    pub(super) secrets: Vec<String>,
    /// Hides what the resources published, also after the test took it.
    published: RefCell<Redactor>,
    generations: Vec<warm::Mask>,
    /// The copies of the target's ranged pool, when it has one, its controller's included.
    pub(super) pool: Option<u32>,
    pub(super) exports: std::collections::BTreeMap<String, String>,
    pub(super) until: Instant,
    capture: Arc<Session>,
}

/// How the workers of a launch ended.
pub(super) struct Ended {
    /// What was not proved gone, or ended wrongly. It stays charged where it was charged.
    faults: Vec<ResourceFault>,
    /// The services that were killed for memory, and given back like any other.
    kills: Vec<ResourceFault>,
}

impl Ended {
    fn all(mut self) -> Vec<ResourceFault> {
        fault::add_kills(&mut self.faults, self.kills);
        self.faults
    }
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
            generations: Vec::new(),
            pool: None,
            exports: Default::default(),
            held: Vec::new(),
            until,
            folders: Vec::new(),
            capture,
            deferred: Vec::new(),
            shelves: Vec::new(),
            waits: Vec::new(),
            retirement: Default::default(),
            servers: Vec::new(),
        }
    }

    fn retire_for_run(
        self,
        req: &Request<'_>,
        grant: Option<&dyn ResourceGrant>,
        gone: bool,
    ) -> Ended {
        let uncertain = self.uncertain.clone();
        let (_, ended) = self.finish_proved(grant, gone, true);
        if !gone || uncertain.load(std::sync::atomic::Ordering::Acquire) {
            req.scratch.retain_for_recovery();
        }
        ended
    }

    /// Hides the secrets among `values` from now on.
    fn remember<'a>(&self, values: impl IntoIterator<Item = (&'a str, &'a str)>) {
        let known = self.published.take();
        self.published.replace(known.with_vars(values));
    }

    fn protect(&self, why: ResourceFault) -> ResourceFault {
        self.generations
            .iter()
            .fold(why.hide(&self.published.borrow()), |why, mask| {
                mask.protect(why)
            })
    }

    /// Why a server that ended by itself no longer serves, when there is one.
    fn lost(&self) -> Option<ResourceFault> {
        let ended = self.servers.iter().find(|server| server.ended())?;
        Some(self.protect(ended.fault()))
    }

    fn finish(
        self,
        grant: Option<&dyn ResourceGrant>,
        borrower_gone: bool,
        case: bool,
    ) -> Vec<ResourceFault> {
        self.finish_proved(grant, borrower_gone, case).1.all()
    }

    fn finish_proved(
        mut self,
        grant: Option<&dyn ResourceGrant>,
        borrower_gone: bool,
        case: bool,
    ) -> (bool, Ended) {
        let mut state = std::mem::take(&mut *fastgate_base::sync::lock(&self.retirement));
        self.folders.append(&mut state.folders);
        if state.setup_uncertain {
            self.uncertain
                .store(true, std::sync::atomic::Ordering::Release);
        }
        let mut faults = state.faults;
        let mut kills = Vec::new();
        // A server can exit early and still prove its tree gone.
        let server_faults = self.stop_servers();
        let settled = case.then(crate::process::finish_case_group);
        let unknown = settled.as_ref().is_some_and(|settled| !settled.reaped);
        if let Some(why) = settled.and_then(|settled| settled.fault("a resource worker")) {
            faults.push(why.into());
        } else if borrower_gone
            && !self.uncertain.load(std::sync::atomic::Ordering::Acquire)
            && let Some(grant) = grant
        {
            for entry in self.held.iter().rev() {
                match cleanup::retire(grant, entry, &self.capture) {
                    Ok(kill) => kills.extend(kill),
                    Err(why) => faults
                        .push(why.within(|why| format!("{} remains charged: {why}", entry.name))),
                }
            }
        } else if !self.held.is_empty() {
            faults.push("cleanup awaits verified borrower retirement".into());
        }
        let unproved =
            !borrower_gone || unknown || self.uncertain.load(std::sync::atomic::Ordering::Acquire);
        if unproved {
            // A shared service keeps its data and its exports in the capture's own folder.
            self.capture.retain_for_recovery();
        }
        for (dir, data) in self.folders.drain(..).rev() {
            // Disarm recursive removal. Only the acquired data tree may
            // be cleared. Leave a replaced or occupied parent for recovery.
            let wrapper = dir.keep();
            if unproved {
                faults.push("private resource files await verified retirement".into());
                continue;
            }
            if remove_private(&data).is_err() || std::fs::remove_dir(wrapper).is_err() {
                faults.push("could not remove private resource files".into());
            }
        }
        let proved = borrower_gone
            && !self.uncertain.load(std::sync::atomic::Ordering::Acquire)
            && faults.is_empty();
        let hidden = |faults: Vec<_>| {
            faults
                .into_iter()
                .map(|fault| self.protect(fault))
                .collect()
        };
        let faults = server_faults.into_iter().chain(faults).collect();
        let ended = Ended {
            faults: hidden(faults),
            kills: hidden(kills),
        };
        (proved, ended)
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
    let count = copies::launch_count(loaded, grant, t, req)?;
    let limit = || {
        let until = Instant::now().checked_add(t.run.timeout);
        until.ok_or("resource deadline overflow")
    };
    let capture = Session::under(t.slice, |p| grant.scratch(p))
        .map_err(|_| "cannot supervise resource commands")?;
    // The run already owns its scratch. The lease separately tracks capture
    // scratch for process recovery, without replacing the run's owner.
    let mut workers = Workers::new(capture, limit()?);
    workers.pool = loaded.copy_range(t.run).map(|_| count);
    let stage = if count > 1 {
        let path = workers
            .capture
            .begin_staging()
            .map_err(|_| "cannot claim copy scratch")?;
        Some(Claimed::claim(&path.join("manifests"))?)
    } else {
        None
    };
    // Its coordinator may wait as long again for a run that uses another version of a service.
    grant.request(t.run.timeout.saturating_mul(2))?;
    let tickets = serial.acquire(req, t)?;
    // The starts of shared services have a limit of their own.
    workers.until = limit()?;
    let batch = Batch::new(req, t, (loaded, grant), Some(count));
    if let Err(why) = batch.launch(t, &tickets, cache, &mut workers, stage.as_ref()) {
        let why = workers.protect(why);
        let cleanup = workers.retire_for_run(req, Some(grant), true);
        if !cleanup.faults.is_empty() {
            serial.block_admission();
        }
        return Err(why.then(cleanup.all()));
    }
    workers
        .loss
        .extend(workers.servers.iter().map(|s| s.ended.clone()));
    Ok(Some(workers))
}

/// Runs the group's `tests` while fresh copies of its services are made for them beside it.
pub(super) fn beside<R>(
    req: &Request<'_>,
    t: &In<'_>,
    workers: Option<&mut Workers>,
    tests: impl FnOnce(Option<&mut Workers>) -> R,
) -> R {
    let (Some(workers), Some(held)) = (workers, req.languages.resources) else {
        return tests(None);
    };
    let shelves = workers.shelves.clone();
    if shelves.is_empty() {
        return tests(Some(workers));
    }
    let usual = match t.part {
        Some(part) => crate::session::target::part_case_order(req, part.parent, t.name).len(),
        None => req.priorities.get(t.name).map_or(0, Vec::len),
    };
    for shelf in &shelves {
        shelf.usual(usual);
    }
    let batch = Batch::new(req, t, held, None);
    let result = service::beside(&batch, &shelves, || tests(Some(&mut *workers)));
    for shelf in shelves {
        let waited = shelf.settle(workers);
        if waited >= WORTH_TELLING {
            let name = held.0.shown(&shelf.name);
            workers.waits.push(format!(
                "fastgate: the tests waited {} in all for a fresh `{name}`",
                fastgate_base::format::duration(waited.as_millis() as u64)
            ));
        }
    }
    result
}

/// A shorter wait of all tests together says nothing of a service.
const WORTH_TELLING: std::time::Duration = std::time::Duration::from_secs(1);

struct Batch<'a> {
    checked: warm::Checks,
    check: Option<crate::machine::WorkCheck>,
    slice: fastgate_exec::process::capture::Parent<'a>,
    loaded: &'a fastgate_workspace::config::Loaded,
    grant: &'a dyn ResourceGrant,
    scratch: &'a fastgate_exec::scratch::Scratch,
    /// How many copies a ranged pool gets. `None` for the cases of a target, which have no pool.
    count: Option<u32>,
    target: &'a str,
}

impl<'a> Batch<'a> {
    fn new(
        req: &Request<'a>,
        t: &In<'a>,
        (loaded, grant): (
            &'a fastgate_workspace::config::Loaded,
            &'a dyn ResourceGrant,
        ),
        count: Option<u32>,
    ) -> Self {
        Self {
            count,
            target: t.name,
            check: t.share.work_check(Box::new(|_| {})),
            slice: t.slice.into(),
            checked: Default::default(),
            loaded,
            grant,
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
            if spec.each_test() {
                let width = self.loaded.case_limit(t.run, u32::MAX).min(t.share.width());
                let capture = workers.capture.clone();
                let shelf = service::Shelf::new(name, width.max(1), workers.until, capture);
                workers.shelves.push(Arc::new(shelf));
            } else if t.run.kind.case_resources() && spec.service.is_none() {
                workers
                    .deferred
                    .push((name.clone(), verified.map(str::to_owned)));
            } else {
                self.start_private(name, t.name, verified, workers, stage)?;
            }
        }
        if !t.run.kind.case_resources() {
            service::fill(self.loaded, t.run, &mut workers.exports)?;
        }
        self.check_bindings(t.name, t.run, workers)?;
        self.check_ready(workers)
    }

    fn check_ready(&self, workers: &Workers) -> Result<(), ResourceFault> {
        // The deadline ends the servers too, so it is looked at before them.
        if Instant::now() >= workers.until {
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
            workers.until,
            None,
            warm::Scope {
                parent: self.slice,
                cases: Some(&self.checked),
                borrower: workers,
            },
        )?;
        if spec.service.is_some() {
            return self.start_alone(name, warm, workers, check);
        }
        let count = spec
            .fixed_copies()
            .or(self.count)
            .ok_or("missing resource pool grant")?;
        let mut copies = copies::Copies::new(count, stage, &mut workers.exports)?;
        let until = workers.until;
        // A failed stop on another worker can still hold a slot.
        // Secure the entire batch before the first external effect.
        let claims = (0..count)
            .map(|index| {
                self.claim(
                    name,
                    (workers.held.len() + index as usize, until),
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
                name,
                published: &workers.published,
                uncertain: &workers.uncertain,
                servers: &mut workers.servers,
                held: &mut workers.held,
                root: &self.loaded.root,
                file: self.loaded.resource_path(name),
                grant: self.grant,
                capture: &workers.capture,
                until,
                server_until: until,
                cancelled: None,
                dir: &dir,
            };
            worker.start(intent, spec, verified, &mut copies, check.clone())?;
        }
        workers.secrets.extend(copies.secrets());
        Ok(())
    }

    /// Makes a service fresh for this group alone.
    fn start_alone(
        &self,
        name: &str,
        warm: Option<warm::Locked<'_>>,
        workers: &mut Workers,
        check: &crate::machine::WorkCheck,
    ) -> Result<(), ResourceFault> {
        let warm = warm.ok_or("a service in the background belongs to the whole run")?;
        let place = (workers.held.len(), workers.until);
        let (intent, dir) = self.claim(
            name,
            place,
            &mut workers.folders,
            &workers.capture,
            Some(&warm),
        )?;
        let mut worker = Worker {
            name,
            published: &workers.published,
            uncertain: &workers.uncertain,
            servers: &mut workers.servers,
            held: &mut workers.held,
            root: &self.loaded.root,
            file: self.loaded.resource_path(name),
            grant: self.grant,
            capture: &workers.capture,
            until: workers.until,
            server_until: workers.until,
            cancelled: None,
            dir: &dir,
        };
        let service = (self.loaded, name);
        let given = Default::default();
        worker.serve(
            service,
            intent,
            Some(&warm),
            given,
            &mut workers.exports,
            check,
        )?;
        Ok(())
    }

    fn claim(
        &self,
        name: &str,
        (held, until): (usize, Instant),
        folders: &mut Vec<(tempfile::TempDir, Claimed)>,
        capture: &Session,
        warm: Option<&warm::Locked<'_>>,
    ) -> Result<(Option<cleanup::Intent<'_>>, Claimed), String> {
        if self.grant.cancelled() || Instant::now() >= until {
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
