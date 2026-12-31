//! A prepared service has a stable directory and a separate queue charge.
//! Hold its registration through readiness and the last copy reservation.
use super::{
    Claimed, GenerationGuard, ResourceFault, ResourceGrant, Session, Worker, Workers, cleanup,
    service::{self, Files, Told, Values},
    worker,
};
use fastgate_resources::{Entry, Phase, Pin, Prepared};
use fastgate_workspace::config::{
    Loaded,
    keys::{resource::ResourceDef, service::ServiceDef},
};
use std::{
    cell::Cell,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

pub(super) struct Locked<'a> {
    pub(super) guard: Box<dyn GenerationGuard + 'a>,
    pub(super) pin: Pin,
    /// The folder with the running service's own files.
    pub(super) prepared: String,
}
mod mask;
pub(super) use mask::Mask;

pub(super) struct Scope<'a> {
    pub(super) parent: fastgate_exec::process::capture::Parent<'a>,
    pub(super) borrower: &'a mut Workers,
}

pub(super) fn acquire<'a>(
    loaded: &Loaded,
    grant: &'a dyn ResourceGrant,
    name: &str,
    until: Instant,
    cancelled: Option<&AtomicBool>,
    scope: Scope<'_>,
) -> Result<Option<Locked<'a>>, ResourceFault> {
    let service = service::definition(loaded, name)?;
    let spec = &loaded.project.resource[name].value;
    if spec.release.is_none() {
        return Ok(None);
    }
    if !fastgate_base::fs::erase::CLAIMED_TREE {
        return Err("warm resources need mount-safe cleanup".into());
    }
    let cost = loaded.resource_memory(name);
    let from = scope.borrower.until;
    let before = service::before(
        loaded,
        grant,
        name,
        (until, cancelled),
        (scope.parent, &mut *scope.borrower),
    )?;
    let until = until + scope.borrower.until.saturating_duration_since(from);
    let interrupted = || {
        grant.cancelled()
            || cancelled.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
    };
    let (guard, entry, mask) = loop {
        if interrupted() || Instant::now() >= until {
            return Err("generation wait interrupted".into());
        }
        let Some(guard) = grant.kept(name, cost)? else {
            grant.wait_kept(name, cost, until, cancelled)?;
            continue;
        };
        let setup = Setup {
            loaded,
            name,
            grant,
            spec,
            service,
            until: until.into(),
            cancelled,
            guard: guard.as_ref(),
            before: &before,
            crowded: false.into(),
        };
        // Recovery may stop this entire scope. It must never own a
        // different resource's background process or a borrower.
        let capture = Session::under(scope.parent, |p| grant.scratch(p))
            .map_err(|_| "cannot supervise generation")?;
        let mut workers = Workers::new(capture, until);
        if let Some(entry) = setup
            .obtain(&mut workers)
            .map_err(|why| workers.protect(why))?
        {
            let mask = Mask::capture(grant, &entry, &workers)?;
            scope.borrower.until += setup.until.get().saturating_duration_since(until);
            break (guard, entry, mask);
        }
        // Another run can need this lock to unwind a conflicting batch.
        // A closed generation cannot gain pins. Reacquire and verify the
        // current receipt from scratch after waiting for this token alone.
        drop(workers);
        guard.wait_for_pins(until, &interrupted)?;
    };
    let data = data(grant, &entry)?;
    let prepared = data
        .path()
        .to_str()
        .ok_or("invalid service path")?
        .to_owned();
    let pin = Pin::for_service(&entry)?;
    scope.borrower.generations.push(mask);
    Ok(Some(Locked {
        guard,
        pin,
        prepared,
    }))
}

fn data(grant: &dyn ResourceGrant, entry: &Entry) -> Result<Claimed, String> {
    let stop = entry
        .stop
        .as_ref()
        .ok_or("missing prepared service receipt")?;
    let root = Claimed::reopen_claim(&cleanup::path(grant.home(), entry), stop.folder)?;
    Claimed::reopen_claim(&root.path().join("data"), stop.data)
}

struct Setup<'a> {
    loaded: &'a Loaded,
    name: &'a str,
    grant: &'a dyn ResourceGrant,
    spec: &'a ResourceDef,
    service: &'a ServiceDef,
    until: Cell<Instant>,
    cancelled: Option<&'a AtomicBool>,
    guard: &'a dyn GenerationGuard,
    /// What the services give that a service depends on.
    before: &'a service::Before,
    /// Whether a service did not start because somebody took a port it had asked for.
    crowded: Cell<bool>,
}

impl Setup<'_> {
    fn worker<'b>(&'b self, workers: &'b mut Workers, dir: &'b Claimed) -> Worker<'b> {
        Worker {
            name: self.loaded.shown(self.name),
            published: &workers.published,
            uncertain: &workers.uncertain,
            servers: &mut workers.servers,
            held: &mut workers.held,
            root: &self.loaded.root,
            grant: self.grant,
            capture: &workers.capture,
            until: self.until.get(),
            server_until: self.until.get(),
            cancelled: self.cancelled,
            dir,
        }
    }

    fn obtain(&self, workers: &mut Workers) -> Result<Option<Entry>, ResourceFault> {
        if let Some(kept) = self.guard.initial() {
            let stop = kept.stop.as_ref().ok_or("missing release receipt")?;
            if let Some(scope) = &stop.cleanup_scope {
                Session::recover_scope(scope)?;
            }
            if stop.retried {
                return Err("prepared service release failed. Verify ownership and run fastgate resources gc".into());
            }
            let mut retiring = kept.clone();
            let mut dead = None;
            if let Some(proof) = kept.kept.as_ref().and_then(|v| v.proof.as_ref())
                && matches!(stop.phase, Phase::Ready { .. })
                && stop.cleanup_scope.is_none()
            {
                if let Some(prior) = Mask::begin_probe(self.grant, kept)? {
                    workers.generations.push(prior);
                }
                let dir = data(self.grant, kept)?;
                let mut worker = self.worker(workers, &dir);
                let files = self.files()?;
                let current = self.evidence()?;
                let scope = worker.capture.recovery_scope()?;
                retiring = self.guard.drain(Some(scope.clone()))?;
                let unready = (&current == proof).then(|| self.answers(&mut worker).err());
                if let Some(None) = unready {
                    if self.evidence()? != current {
                        return Err(self.changed(&files, "readiness"));
                    }
                    worker.remaining()?;
                    self.guard.checked(&scope)?;
                    return Ok(Some(kept.clone()));
                }
                let uncertain = worker.uncertain.load(std::sync::atomic::Ordering::Acquire);
                if uncertain {
                    return Err("prepared service probe retirement unconfirmed".into());
                }
                worker.remaining()?;
                dead = unready.flatten();
            }
            let kill = dead.take_if(|why| why.is_kill());
            if self.guard.pinned()? {
                // Its other borrowers give it back. A new server would meet the same limit.
                if let Some(kill) = kill {
                    return Err(kill);
                }
                return Ok(None);
            }
            let released = self.release(&retiring, workers)?;
            // The inputs are the same, so a new server would meet the same limit.
            if let Some(kill) = kill.or(released.filter(|_| dead.is_some())) {
                return Err(kill);
            }
            // A replacement has a new folder and publications of its own.
            workers.generations.clear();
            workers.published.take();
        }
        self.make_room(&workers.capture)?;
        // The wait for another version's run is not this group's own time.
        workers.until = self.until.get();
        let built = self.build(workers);
        if built.is_err() && self.crowded.take() {
            workers.published.take();
            return self.build(workers).map(Some);
        }
        built.map(Some)
    }

    /// Ends the older versions of a service that chooses its port, name or folder itself, because
    /// the new one gets the same.
    fn make_room(&self, capture: &Arc<Session>) -> Result<(), ResourceFault> {
        if self.service.request.is_empty() {
            let until = self.until.get();
            let stopped = || self.interrupted();
            let older = self.grant.end_older(self.name, capture, (until, &stopped));
            let waited = older?;
            self.until.set(until + waited);
        }
        Ok(())
    }

    fn interrupted(&self) -> bool {
        let told = |flag: &AtomicBool| flag.load(std::sync::atomic::Ordering::Acquire);
        self.grant.cancelled() || self.cancelled.is_some_and(told)
    }

    /// Whether the running service still answers. A run asks a service once.
    fn answers(&self, worker: &mut Worker<'_>) -> Result<(), ResourceFault> {
        let asked = self.asked()?;
        if worker.dir.read_bounded(&asked, 1)?.is_some() {
            return Ok(());
        }
        let values = Values::read(worker.dir.path())?;
        let told = Told::new(self.loaded, self.name, &values)?;
        let check = self.grant.probe_check()?;
        worker.there(self.spec, (self.service, &values), &told, false, &check)?;
        Ok(worker.dir.write_once(&asked, b"")?)
    }

    /// The file that says that this run asked the service already.
    fn asked(&self) -> Result<String, String> {
        Ok(format!("answered-{}", self.grant.owner("command/1")?.run))
    }

    /// Runs the service's commands until it answers, and keeps what they wrote.
    fn begin(&self, worker: &mut Worker<'_>, values: &mut Values) -> Result<(), ResourceFault> {
        let check = self.grant.probe_check()?;
        let told = Told::new(self.loaded, self.name, values)?;
        values.said = worker.begin(&self.spec.prepare, &told, &check)?;
        values.write(worker.dir)?;
        let told = Told::new(self.loaded, self.name, values)?;
        worker.there(self.spec, (self.service, values), &told, true, &check)?;
        Ok(worker.dir.write_once(&self.asked()?, b"")?)
    }

    /// What the running service was made of.
    fn evidence(&self) -> Result<String, String> {
        // What ran before the computer started anew is gone, whatever its files say.
        let boot = fastgate_base::process::boot_id().map_err(|_| "cannot tell this boot")?;
        let content = service::service_content(self.loaded, self.name, self.grant.home())?;
        Ok(format!("{content} {boot} {}", self.before.lives.join(" ")))
    }

    /// The files of a service of the project, to name the one that its commands change.
    fn files(&self) -> Result<Files, String> {
        Files::now(self.loaded, self.name, self.grant.home())
    }

    fn changed(&self, files: &Files, when: &str) -> ResourceFault {
        files
            .changed(self.loaded, self.name, self.grant.home())
            .unwrap_or_else(|| format!("prepared service changed during {when}"))
            .into()
    }

    fn build(&self, workers: &mut Workers) -> Result<Entry, ResourceFault> {
        let mut entry = self.guard.owner().intent(
            self.loaded.shown(self.name),
            self.loaded.resource_memory(self.name),
        );
        entry.kept = Some(Prepared {
            port: worker::port()?,
            proof: None,
            releasing: false,
        });
        let intent =
            cleanup::Intent::service(self.grant, self.loaded, self.name, entry, self.guard)?;
        let dir = intent.data.clone();
        let mut worker = self.worker(workers, &dir);
        let files = self.files()?;
        let key = self.evidence()?;
        let mut values = Values::draw(self.service, &dir, self.before.given.clone())?;
        let told = Told::new(self.loaded, self.name, &values)?;
        let scope = Some(worker.capture.recovery_scope()?);
        let recorded = intent.register(scope, &dir, &told.env, &told.bindings(&dir))?;
        if let Err(why) = self.started(&mut worker, &mut values, &key, &files) {
            let unsure = worker.uncertain.load(std::sync::atomic::Ordering::Acquire);
            if worker.interrupted() || unsure {
                return Err(why);
            }
            let released = self.release(&recorded, workers);
            let taken = values.ports(self.service).any(crate::requested::taken);
            self.crowded.set(taken && released.is_ok());
            return Err(why.then(released.unwrap_or_else(Some)));
        }
        self.proved(&recorded, key, &values)
    }

    /// Starts the service. What it was made of must stay `key` meanwhile.
    fn started(
        &self,
        worker: &mut Worker<'_>,
        values: &mut Values,
        key: &str,
        files: &Files,
    ) -> Result<(), ResourceFault> {
        self.begin(worker, values)?;
        if self.evidence()? != key {
            return Err(self.changed(files, "setup"));
        }
        worker.remaining().map(drop)
    }

    /// Records that the service answers, and what it was made of.
    fn proved(
        &self,
        recorded: &Entry,
        key: String,
        values: &Values,
    ) -> Result<Entry, ResourceFault> {
        let mut ready = recorded.clone();
        ready.kept.as_mut().ok_or("missing generation")?.proof = Some(key);
        ready
            .stop
            .as_mut()
            .ok_or("missing release plan")?
            .cleanup_scope = None;
        let names = values.names(self.service);
        self.guard
            .prepared(&recorded.encode()?, &ready.encode()?, &names)?;
        Ok(ready)
    }

    fn release(
        &self,
        entry: &Entry,
        workers: &Workers,
    ) -> Result<Option<ResourceFault>, ResourceFault> {
        if self.interrupted() || Instant::now() >= self.until.get() {
            return Err("prepared service release deferred until recovery".into());
        }
        cleanup::close(
            self.grant.home(),
            entry,
            self.guard,
            Some(self.grant),
            &workers.capture,
            Some(true),
            |_| self.grant.stop_check(),
        )
    }
}
