//! A prepared service has a stable directory and a separate queue charge.
//! Hold its registration through readiness and the last copy reservation.
use super::{
    Claimed, GenerationGuard, ResourceFault, ResourceGrant, Session, Worker, Workers, cleanup,
    service::{self, Files, Told, Values},
    worker,
};
use crate::resource_command::{command, environment, program};
use fastgate_resources::{Entry, Phase, Pin, Prepared};
use fastgate_workspace::config::{
    Loaded,
    keys::{
        resource::{Bindings, ResourceCommand, ResourceDef},
        service::ServiceDef,
    },
};
use std::{
    cell::Cell,
    collections::BTreeMap,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

pub(super) struct Locked<'a> {
    pub(super) guard: Box<dyn GenerationGuard + 'a>,
    pub(super) pin: Pin,
    pub(super) identity: Option<String>,
    pub(super) shared: Option<String>,
    pub(super) prepared: String,
}

// A case group checks a particular generation once. Each case still
// verifies the live receipt and inputs under the generation lock.
#[derive(Default)]
pub(super) struct Checks(std::sync::Mutex<BTreeMap<String, Checked>>);

#[derive(Clone)]
struct Checked {
    pin: Pin,
    identity: Option<String>,
    mask: Mask,
}

mod mask;
pub(super) use mask::Mask;

pub(super) struct Scope<'a> {
    pub(super) parent: fastgate_exec::process::capture::Parent<'a>,
    pub(super) cases: Option<&'a Checks>,
    pub(super) borrower: &'a mut Workers,
}

pub(super) fn acquire<'a>(
    loaded: &Loaded,
    grant: &'a dyn ResourceGrant,
    name: &str,
    verified: Option<&str>,
    until: Instant,
    cancelled: Option<&AtomicBool>,
    scope: Scope<'_>,
) -> Result<Option<Locked<'a>>, ResourceFault> {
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
    let (guard, (entry, identity, shared), mask) = loop {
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
            until: until.into(),
            cancelled,
            verified,
            guard: guard.as_ref(),
            before: &before,
            crowded: false.into(),
        };
        if let Some(checks) = scope.cases
            && let Some((result, mask)) = setup.confirm(checks, scope.borrower)?
        {
            break (guard, result, mask);
        }
        // Recovery may stop this entire scope. It must never own a
        // different resource's background process or a borrower.
        let capture = Session::under(scope.parent, |p| grant.scratch(p))
            .map_err(|_| "cannot supervise generation")?;
        let mut workers = Workers::new(capture, until);
        if let Some(result) = setup
            .obtain(&mut workers)
            .map_err(|why| workers.protect(why))?
        {
            let mask = Mask::capture(grant, &result.0, &workers)?;
            scope.borrower.until += setup.until.get().saturating_duration_since(until);
            break (guard, result, mask);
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
    if let Some(checks) = scope.cases {
        fastgate_base::sync::lock(&checks.0).insert(
            name.into(),
            Checked {
                pin: pin.clone(),
                identity: identity.clone(),
                mask: mask.clone(),
            },
        );
    }
    scope.borrower.generations.push(mask);
    Ok(Some(Locked {
        guard,
        pin,
        identity,
        shared,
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

type Ready = (Entry, Option<String>, Option<String>);

struct Setup<'a> {
    loaded: &'a Loaded,
    name: &'a str,
    grant: &'a dyn ResourceGrant,
    spec: &'a ResourceDef,
    until: Cell<Instant>,
    cancelled: Option<&'a AtomicBool>,
    verified: Option<&'a str>,
    guard: &'a dyn GenerationGuard,
    /// What the services give that a service depends on.
    before: &'a service::Before,
    /// Whether a service did not start because somebody took a port it had asked for.
    crowded: Cell<bool>,
}

impl Setup<'_> {
    fn worker<'b>(&'b self, workers: &'b mut Workers, dir: &'b Claimed) -> Worker<'b> {
        Worker {
            name: self.name,
            published: &workers.published,
            uncertain: &workers.uncertain,
            servers: &mut workers.servers,
            held: &mut workers.held,
            root: &self.loaded.root,
            file: self.loaded.resource_path(self.name),
            grant: self.grant,
            capture: &workers.capture,
            until: self.until.get(),
            server_until: self.until.get(),
            cancelled: self.cancelled,
            dir,
        }
    }

    fn confirm(
        &self,
        checks: &Checks,
        workers: &mut Workers,
    ) -> Result<Option<(Ready, Mask)>, ResourceFault> {
        let Some(Checked {
            pin,
            identity,
            mask,
        }) = fastgate_base::sync::lock(&checks.0).get(self.name).cloned()
        else {
            return Ok(None);
        };
        let Some(entry) = self.guard.initial() else {
            return Ok(None);
        };
        let stop = entry.stop.as_ref().ok_or("missing release receipt")?;
        let Some(proof) = entry
            .kept
            .as_ref()
            .filter(|v| !v.releasing)
            .and_then(|v| v.proof.as_ref())
        else {
            return Ok(None);
        };
        if stop.retried
            || stop.cleanup_scope.is_some()
            || !matches!(stop.phase, Phase::Ready { .. })
            || Pin::for_service(entry)? != pin
        {
            return Ok(None);
        }
        let dir = data(self.grant, entry)?;
        let worker = self.worker(workers, &dir);
        let (observed, current) = self
            .evidence(&worker, None)
            .map_err(|why| mask.protect(why))?;
        if observed != identity {
            return Err("prepared service identity changed between cases".into());
        }
        if &current != proof {
            return Err("prepared service inputs changed between cases".into());
        }
        worker.remaining()?;
        Ok(Some(((entry.clone(), identity, None), mask)))
    }

    fn obtain(&self, workers: &mut Workers) -> Result<Option<Ready>, ResourceFault> {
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
                let (identity, current) = self.evidence(&worker, self.verified)?;
                let scope = worker.capture.recovery_scope()?;
                retiring = self.guard.drain(Some(scope.clone()))?;
                let unready = (&current == proof)
                    .then(|| self.answers(&mut worker, kept, identity.as_deref()).err());
                if let Some(None) = unready {
                    let shared = self.handoff(&worker, identity.as_deref())?;
                    if self.evidence(&worker, None)? != (identity.clone(), current) {
                        return Err(self.changed(files.as_ref(), "readiness"));
                    }
                    worker.remaining()?;
                    self.guard.checked(&scope)?;
                    return Ok(Some((kept.clone(), identity, shared)));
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
        let own_place = |service: &ServiceDef| service.request.is_empty();
        if self.spec.service.as_ref().is_some_and(own_place) {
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
    fn answers(
        &self,
        worker: &mut Worker<'_>,
        kept: &Entry,
        identity: Option<&str>,
    ) -> Result<(), ResourceFault> {
        let Some(service) = &self.spec.service else {
            return worker.generation_steps(self.spec, kept, &self.spec.ready, identity);
        };
        let asked = self.asked()?;
        if worker.dir.read_bounded(&asked, 1)?.is_some() {
            return Ok(());
        }
        let values = Values::read(worker.dir.path())?;
        let told = Told::new(self.loaded, self.name, &values)?;
        let check = self.grant.probe_check()?;
        worker.there(self.spec, (service, &values), &told, false, &check)?;
        Ok(worker.dir.write_once(&asked, b"")?)
    }

    /// The file that says that this run asked the service already.
    fn asked(&self) -> Result<String, String> {
        Ok(format!("answered-{}", self.grant.owner("command/1")?.run))
    }

    /// Runs the service's commands until it answers, and keeps what they wrote.
    fn begin(
        &self,
        service: &ServiceDef,
        worker: &mut Worker<'_>,
        values: &mut Values,
    ) -> Result<(), ResourceFault> {
        let check = self.grant.probe_check()?;
        let told = Told::new(self.loaded, self.name, values)?;
        values.said = worker.begin(&self.spec.prepare, &told, &check)?;
        values.write(worker.dir)?;
        let told = Told::new(self.loaded, self.name, values)?;
        worker.there(self.spec, (service, values), &told, true, &check)?;
        Ok(worker.dir.write_once(&self.asked()?, b"")?)
    }

    fn handoff(
        &self,
        worker: &Worker<'_>,
        identity: Option<&str>,
    ) -> Result<Option<String>, String> {
        (self.spec.share == fastgate_workspace::config::keys::resource::Share::Run
            && self.spec.service.is_none())
        .then(|| worker.generation(self.spec, identity))
        .transpose()
    }

    fn evidence(
        &self,
        worker: &Worker<'_>,
        verified: Option<&str>,
    ) -> Result<(Option<String>, String), ResourceFault> {
        if self.spec.service.is_some() {
            // What ran before the computer started anew is gone, whatever its files say.
            let boot = fastgate_base::process::boot_id().map_err(|_| "cannot tell this boot")?;
            let content = service::service_content(self.loaded, self.name, self.grant.home())?;
            return Ok((
                None,
                format!("{content} {boot} {}", self.before.lives.join(" ")),
            ));
        }
        let env = environment();
        let identity = worker.answer(self.spec, verified, &env, &self.grant.probe_check()?)?;
        let key = match worker.seed_key(self.spec, &env, identity.as_deref())? {
            Some(key) => key,
            None => format!(
                "{}:{}",
                self.grant.owner("command/1")?.run,
                worker.generation(self.spec, identity.as_deref())?
            ),
        };
        Ok((identity, key))
    }

    /// The files of a service of the project, to name the one that its commands change.
    fn files(&self) -> Result<Option<Files>, String> {
        let is_service = self.spec.service.is_some();
        is_service
            .then(|| Files::now(self.loaded, self.name, self.grant.home()))
            .transpose()
    }

    fn changed(&self, files: Option<&Files>, when: &str) -> ResourceFault {
        let file = files.and_then(|old| old.changed(self.loaded, self.name, self.grant.home()));
        file.unwrap_or_else(|| format!("prepared service changed during {when}"))
            .into()
    }

    fn build(&self, workers: &mut Workers) -> Result<Ready, ResourceFault> {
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
        let (identity, key) = self.evidence(&worker, self.verified)?;
        let building = intent.entry.clone();
        let service = self.spec.service.as_ref();
        let mut values = service
            .map(|service| Values::draw(service, &dir, self.before.given.clone()))
            .transpose()?;
        let told = values
            .as_ref()
            .map(|values| Told::new(self.loaded, self.name, values))
            .transpose()?;
        let vars = match &told {
            Some(told) => told.bindings(&dir),
            None => bindings(self.spec, &building, &dir, identity.as_deref())?,
        };
        let env = told
            .as_ref()
            .map_or_else(environment, |told| told.env.clone());
        let recorded =
            intent.register(Some(worker.capture.recovery_scope()?), &dir, &env, &vars)?;
        let result = (|| {
            if let (Some(service), Some(values)) = (service, &mut values) {
                self.begin(service, &mut worker, values)?;
            } else {
                let steps = [&self.spec.prepare, &self.spec.ready];
                for steps in steps {
                    worker.generation_steps(self.spec, &recorded, steps, identity.as_deref())?;
                }
            }
            let shared = self.handoff(&worker, identity.as_deref())?;
            if self.evidence(&worker, None)? != (identity.clone(), key.clone()) {
                return Err(self.changed(files.as_ref(), "setup"));
            }
            worker.remaining().map(|_| shared)
        })();
        let shared = match result {
            Ok(shared) => shared,
            Err(why) => {
                if !worker.interrupted()
                    && !worker.uncertain.load(std::sync::atomic::Ordering::Acquire)
                {
                    let released = self.release(&recorded, workers);
                    if let (Some(service), Some(values)) = (service, &values) {
                        let taken = values.ports(service).any(crate::requested::taken);
                        self.crowded.set(taken && released.is_ok());
                    }
                    return Err(why.then(released.unwrap_or_else(Some)));
                }
                return Err(why);
            }
        };
        let mut ready = recorded.clone();
        ready.kept.as_mut().ok_or("missing generation")?.proof = Some(key);
        ready
            .stop
            .as_mut()
            .ok_or("missing release plan")?
            .cleanup_scope = None;
        self.guard
            .change(Some(&recorded.encode()?), Some(&ready.encode()?))?;
        Ok((ready, identity, shared))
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
            &workers.capture,
            Some(true),
            |_| self.grant.stop_check(),
        )
    }
}

fn bindings<'a>(
    spec: &ResourceDef,
    entry: &'a Entry,
    dir: &'a Claimed,
    identity: Option<&'a str>,
) -> Result<Bindings<'a>, String> {
    let service = entry.kept.as_ref().ok_or("missing generation state")?;
    let path = dir.path().to_str().ok_or("invalid service path")?;
    let id = entry.token.as_str();
    Ok(Bindings {
        id: Some(id),
        generation: Some(id),
        prepared: Some(path),
        dir: Some(path),
        port: Some(&service.port),
        identity,
        output: None,
        memory: spec.memory(),
        values: None,
    })
}

impl Worker<'_> {
    fn generation_steps(
        &self,
        spec: &ResourceDef,
        entry: &Entry,
        steps: &[ResourceCommand],
        identity: Option<&str>,
    ) -> Result<(), ResourceFault> {
        let mut env = environment();
        let mut bound = BTreeMap::new();
        let check = self.grant.probe_check()?;
        let vars = bindings(spec, entry, self.dir, identity)?;
        for cmd in steps {
            let name = format!("{}{}", worker::OUTPUT, fastgate_base::RunId::generate());
            let output = self.dir.path().join(&name);
            let vars = Bindings {
                output: output.to_str(),
                ..vars
            };
            let tool = program(self.root, cmd, &env, &vars)?;
            let child = command(self.root, cmd, &tool, &env, &vars)?;
            self.dir.new_file(&name)?;
            let result = self.execute(cmd, &child, &*check);
            let bytes = self.dir.read_bounded(&name, 64 * 1024)?;
            self.publishing(bytes.as_deref().unwrap_or_default(), Some(entry))?;
            if bytes.is_some() {
                self.dir.remove(&name)?;
            }
            result?;
            let bytes = bytes.ok_or("missing generation output")?;
            worker::exports(&bytes, &mut bound, &mut env)?;
        }
        Ok(())
    }
}
