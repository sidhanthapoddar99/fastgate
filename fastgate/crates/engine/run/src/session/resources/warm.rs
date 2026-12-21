//! A prepared service has a stable directory and a separate queue charge.
//! Hold its registration through readiness and the last copy reservation.
use super::{
    Claimed, GenerationGuard, ResourceFault, ResourceGrant, Session, Worker, Workers, cleanup,
    worker,
};
use crate::resource_command::{command, environment, program};
use fastgate_resources::{Entry, Phase, Pin, Prepared};
use fastgate_workspace::config::{
    Loaded,
    keys::resource::{Bindings, ResourceCommand, ResourceDef},
};
use std::{collections::BTreeMap, sync::atomic::AtomicBool, time::Instant};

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

#[derive(Clone)]
pub(super) enum Mask {
    Known(std::sync::Arc<super::Redactor>),
    Unknown,
}

impl Mask {
    pub(super) fn protect(&self, why: ResourceFault) -> ResourceFault {
        match self {
            Self::Known(mask) => why.hide(mask),
            Self::Unknown => why.withheld(cleanup::WITHHELD),
        }
    }
}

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
    let cost = loaded.container_memory();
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
            until,
            cancelled,
            verified,
            guard: guard.as_ref(),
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
        let private = guard.initial().filter(|entry| {
            Pin::for_service(entry)
                .and_then(|pin| {
                    pin.prepared_folder(&fastgate_store::Area::Resources.path(grant.home()))
                })
                .and_then(|parent| cleanup::may_have_published(&parent))
                .unwrap_or(true)
        });
        let obtained = setup.obtain(&mut workers).map_err(|why| {
            if private.is_some() {
                why.withheld(cleanup::WITHHELD)
            } else {
                workers.protect(why)
            }
        })?;
        if let Some(result) = obtained {
            let mask = if private.is_some_and(|prior| prior.token == result.0.token) {
                Mask::Unknown
            } else {
                Mask::Known(std::sync::Arc::new(workers.published.take()))
            };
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
    until: Instant,
    cancelled: Option<&'a AtomicBool>,
    verified: Option<&'a str>,
    guard: &'a dyn GenerationGuard,
}

impl Setup<'_> {
    fn worker<'b>(&'b self, workers: &'b mut Workers, dir: &'b Claimed) -> Worker<'b> {
        Worker {
            published: &workers.published,
            uncertain: &workers.uncertain,
            servers: &mut workers.servers,
            held: &mut workers.held,
            root: &self.loaded.root,
            file: self.loaded.resource_path(self.name),
            grant: self.grant,
            capture: &workers.capture,
            until: self.until,
            server_until: self.until,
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
            if let Some(proof) = kept.kept.as_ref().and_then(|v| v.proof.as_ref())
                && matches!(stop.phase, Phase::Ready { .. })
                && stop.cleanup_scope.is_none()
            {
                let dir = data(self.grant, kept)?;
                let worker = self.worker(workers, &dir);
                let (identity, current) = self.evidence(&worker, self.verified)?;
                let scope = worker.capture.recovery_scope()?;
                retiring = self.guard.drain(Some(scope.clone()))?;
                if &current == proof
                    && worker
                        .generation_steps(kept, &self.spec.ready, identity.as_deref())
                        .is_ok()
                {
                    let shared = self.handoff(&worker, identity.as_deref())?;
                    if self.evidence(&worker, None)? != (identity.clone(), current) {
                        return Err("prepared service changed during readiness".into());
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
            }
            if self.guard.pinned()? {
                return Ok(None);
            }
            self.release(&retiring, workers)?;
        }
        self.build(workers).map(Some)
    }

    fn handoff(
        &self,
        worker: &Worker<'_>,
        identity: Option<&str>,
    ) -> Result<Option<String>, String> {
        (self.spec.share == fastgate_workspace::config::keys::resource::Share::Run)
            .then(|| worker.generation(self.spec, identity))
            .transpose()
    }

    fn evidence(
        &self,
        worker: &Worker<'_>,
        verified: Option<&str>,
    ) -> Result<(Option<String>, String), ResourceFault> {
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

    fn build(&self, workers: &mut Workers) -> Result<Ready, ResourceFault> {
        let mut entry = self
            .guard
            .owner()
            .intent(self.name, self.loaded.container_memory());
        entry.kept = Some(Prepared {
            port: worker::port()?,
            proof: None,
            releasing: false,
        });
        let intent = cleanup::Intent::service(self.grant, self.loaded, entry, self.guard)?;
        let dir = intent.data.clone();
        let worker = self.worker(workers, &dir);
        let (identity, key) = self.evidence(&worker, self.verified)?;
        let building = intent.entry.clone();
        let vars = bindings(&building, &dir, identity.as_deref())?;
        let env = environment();
        let recorded =
            intent.register(Some(worker.capture.recovery_scope()?), &dir, &env, &vars)?;
        let result = (|| {
            worker.generation_steps(&recorded, &self.spec.prepare, identity.as_deref())?;
            worker.generation_steps(&recorded, &self.spec.ready, identity.as_deref())?;
            let shared = self.handoff(&worker, identity.as_deref())?;
            if self.evidence(&worker, None)? != (identity.clone(), key.clone()) {
                return Err("prepared service changed during setup".into());
            }
            worker.remaining().map(|_| shared)
        })();
        let shared = match result {
            Ok(shared) => shared,
            Err(why) => {
                if !worker.interrupted()
                    && !worker.uncertain.load(std::sync::atomic::Ordering::Acquire)
                {
                    let released = self.release(&recorded, workers).err();
                    return Err(why.then(released));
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

    fn release(&self, entry: &Entry, workers: &Workers) -> Result<(), ResourceFault> {
        let cancelled = || {
            self.grant.cancelled()
                || self
                    .cancelled
                    .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
        };
        if cancelled() || Instant::now() >= self.until {
            return Err("prepared service release deferred until recovery".into());
        }
        cleanup::close(
            self.grant.home(),
            entry,
            self.guard,
            &workers.capture,
            Some(true),
            |_| self.grant.probe_check(),
        )
    }
}

fn bindings<'a>(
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
    })
}

impl Worker<'_> {
    fn generation_steps(
        &self,
        entry: &Entry,
        steps: &[ResourceCommand],
        identity: Option<&str>,
    ) -> Result<(), ResourceFault> {
        let mut env = environment();
        let mut bound = BTreeMap::new();
        let check = self.grant.probe_check()?;
        let vars = bindings(entry, self.dir, identity)?;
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
