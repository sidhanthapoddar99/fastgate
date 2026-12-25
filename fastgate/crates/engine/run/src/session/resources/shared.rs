//! A run owns its service. Jobs get only a sealed reference to its private
//! exports, which expire with the owner's supervised scratch.
pub mod order;
mod pool;
mod serial;
use super::{Batch, Claimed, ResourceFault, ResourceGrant, Session, Worker, Workers, cleanup};
use crate::verdict_cache::SealedFile;
use fastgate_workspace::config::Loaded;
pub use pool::{RunServices, SharedRequest};
use serde::{Deserialize, Serialize};
pub(in crate::session) use serial::Serial;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Instant};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SharedTicket {
    #[serde(skip)]
    loss: Vec<Arc<std::sync::atomic::AtomicBool>>,
    folder: PathBuf,
    id: (u64, u64),
    seal: SealedFile,
}

#[derive(Serialize, Deserialize)]
struct Exports {
    name: String,
    generation: String,
    values: BTreeMap<String, String>,
}

impl Worker<'_> {
    pub(super) fn generation(
        &self,
        spec: &fastgate_workspace::config::keys::resource::ResourceDef,
        identity: Option<&str>,
    ) -> Result<String, String> {
        use sha2::{Digest, Sha256};
        let vars = fastgate_workspace::config::keys::resource::Bindings {
            identity,
            ..spec.bindings()
        };
        let mut names = crate::verdict_cache::resource_names(self.root, spec, &vars);
        let env = crate::resource_command::environment();
        // A missing optional probe or a dynamic command may still run
        // with the available inputs. The pass key keeps its stricter rule.
        let tools: Vec<_> = spec
            .commands()
            .map(|step| self.tool_chains(step, &env, &vars).ok())
            .collect();
        for tools in tools
            .iter()
            .flatten()
            .flat_map(|(_, commands)| commands.values().flatten())
        {
            names.extend(tools.keys().filter(|p| p.is_relative()).cloned());
        }
        names.push(
            self.file
                .strip_prefix(self.root)
                .unwrap_or(self.file)
                .to_owned(),
        );
        let inputs = self.seed_inputs(spec, names)?;
        let bytes = serde_json::to_vec(&(spec, identity, tools, inputs))
            .map_err(|_| "invalid shared resource generation")?;
        Ok(fastgate_base::hex::encode(Sha256::digest(bytes)))
    }
}

impl Batch<'_> {
    pub(super) fn receive(
        &self,
        ticket: &SharedTicket,
        name: &str,
        verified: Option<&str>,
        workers: &mut Workers,
    ) -> Result<(), ResourceFault> {
        let dir = Claimed::reopen_claim(&ticket.folder, ticket.id)?;
        let bytes = ticket.seal.read_checked(1024 * 1024)?;
        let exports: Exports =
            serde_json::from_slice(&bytes).map_err(|_| "invalid shared resource handoff")?;
        let spec = &self.loaded.project.resource[name].value;
        let worker = Worker {
            name,
            published: &workers.published,
            root: &self.loaded.root,
            file: self.loaded.resource_path(name),
            dir: &dir,
            grant: self.grant,
            capture: &workers.capture,
            held: &mut workers.held,
            uncertain: &workers.uncertain,
            servers: &mut workers.servers,
            cancelled: None,
            until: workers.until,
            server_until: workers.until,
        };
        let changed = if spec.service.is_some() {
            super::service::service_content(self.loaded, name, self.grant.home())?
                != exports.generation
        } else {
            let env = crate::resource_command::environment();
            let identity = worker.answer(spec, None, &env, &self.grant.probe_check()?)?;
            verified.is_some_and(|v| Some(v) != identity.as_deref())
                || worker.generation(spec, identity.as_deref())? != exports.generation
        };
        if changed
            || exports.name != name
            || spec.share != fastgate_workspace::config::keys::resource::Share::Run
        {
            return Err("shared resource generation changed before launch".into());
        }
        workers.loss.extend(ticket.loss.iter().cloned());
        let values = exports.values.iter();
        workers.remember(values.map(|(k, v)| (k.as_str(), v.as_str())));
        let bound = &mut workers.exports;
        for (key, value) in exports.values {
            if bound.keys().any(|k| k.eq_ignore_ascii_case(&key)) {
                return Err("duplicate shared resource output".into());
            }
            bound.insert(key, value);
        }
        Ok(())
    }
}

#[must_use]
struct SharedService {
    workers: Workers,
    ticket: SharedTicket,
}

impl SharedService {
    fn start(
        loaded: &Loaded,
        name: &str,
        grant: &dyn ResourceGrant,
        parent: Option<&fastgate_exec::isolation::Unit>,
        (until, readiness): (Instant, std::time::Duration),
        order: usize,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, ResourceFault> {
        let capture = Session::under(parent, |p| grant.scratch(p))
            .map_err(|_| "cannot supervise a shared service")?;
        if !capture.can_overlap() {
            return Err("a shared service requires independent process isolation".into());
        }
        let folder = capture
            .begin_staging()
            .map_err(|_| "cannot allocate private service scratch")?;
        let handoff = Claimed::claim(&folder.join("handoff"))?;
        let mut workers = Workers::new(capture, until);
        let ready = Instant::now()
            .checked_add(readiness)
            .ok_or("readiness deadline overflow")?;
        match workers.start_service(
            loaded,
            name,
            (grant, parent),
            &handoff,
            order,
            (ready, cancel),
        ) {
            Ok(ticket) => Ok(Self { workers, ticket }),
            Err(why) => {
                let why = workers.protect(why);
                Err(why.then(workers.finish(Some(grant), true, false)))
            }
        }
    }

    fn ticket(&self) -> SharedTicket {
        self.ticket.clone()
    }

    fn lost(&self) -> bool {
        self.workers.servers.iter().any(|s| s.ended())
    }

    fn lost_fault(&self) -> ResourceFault {
        let lost = self.workers.lost();
        lost.unwrap_or_else(|| "exited before launch".into())
    }

    fn retire(self, grant: &dyn ResourceGrant, borrowers_gone: bool) -> Result<(), ResourceFault> {
        ResourceFault::any(self.workers.finish(Some(grant), borrowers_gone, false))
    }
}

impl Workers {
    fn start_service(
        &mut self,
        loaded: &Loaded,
        name: &str,
        (grant, parent): (&dyn ResourceGrant, Option<&fastgate_exec::isolation::Unit>),
        handoff: &Claimed,
        order: usize,
        (ready, cancel): (Instant, &std::sync::atomic::AtomicBool),
    ) -> Result<SharedTicket, ResourceFault> {
        let spec = &loaded.project.resource[name].value;
        let from = self.until;
        let before = match (&spec.service, &spec.release) {
            (Some(_), None) => super::service::before(
                loaded,
                grant,
                name,
                (ready, Some(cancel)),
                (parent.into(), self),
            )?,
            _ => Default::default(),
        };
        let warm = super::warm::acquire(
            loaded,
            grant,
            name,
            None,
            ready + self.until.saturating_duration_since(from),
            Some(cancel),
            super::warm::Scope {
                parent: parent.into(),
                cases: None,
                borrower: self,
            },
        )?;
        // The start's own time begins after the wait for another version's run.
        let ready = ready + self.until.saturating_duration_since(from);
        let intent = (warm.is_some() || !spec.supervised())
            .then(|| cleanup::Intent::new(grant, loaded, name, order, warm.as_ref()))
            .transpose()?;
        let dir = match &intent {
            Some(i) => i.data.clone(),
            None => handoff.claim_child("data")?,
        };
        let mut worker = Worker {
            name,
            published: &self.published,
            root: &loaded.root,
            file: loaded.resource_path(name),
            dir: &dir,
            grant,
            capture: &self.capture,
            held: &mut self.held,
            uncertain: &self.uncertain,
            servers: &mut self.servers,
            cancelled: Some(cancel),
            until: ready,
            server_until: self.until,
        };
        let generation = if spec.service.is_some() {
            worker.serve(
                (loaded, name),
                intent,
                warm.as_ref(),
                before.given,
                &mut self.exports,
                &grant.probe_check()?,
            )?
        } else {
            let mut copies = super::copies::Copies::new(1, None, &mut self.exports)?;
            copies.attach(warm);
            worker
                .start(intent, spec, None, &mut copies, grant.probe_check()?)?
                .ok_or("expected a shared resource")?
        };
        let output = Exports {
            name: name.into(),
            generation,
            values: std::mem::take(&mut self.exports),
        };
        let bytes = serde_json::to_vec(&output).map_err(|_| "invalid shared service exports")?;
        let seal = SealedFile::write(&handoff.path().join("exports.json"), &bytes)?;
        Ok(SharedTicket {
            loss: self.servers.iter().map(|s| s.ended.clone()).collect(),
            folder: handoff.path().to_owned(),
            id: handoff.identity(),
            seal,
        })
    }
}
