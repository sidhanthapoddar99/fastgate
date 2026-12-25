//! The worker can consume only the container share of its verified grant.

use crate::frame::worker::DatabaseWork;
use fastgate_exec::process::room::Told;
use fastgate_queue::{CancelProbe, Lease};
use fastgate_resources::{Entry, Journal, Owner};
use fastgate_run::session::{GenerationGuard, ResourceGrant};
pub(super) mod kept;
mod older;
use fastgate_store::Home;
use fastgate_workspace::config::Loaded;

type Tickets = std::collections::BTreeMap<String, fastgate_run::session::SharedTicket>;

pub(crate) struct Grant<'a> {
    shared: Option<&'a fastgate_link::events::Endpoint>,
    tickets: std::sync::OnceLock<Tickets>,
    home: &'a Home,
    project: &'a fastgate_store::ProjectId,
    lease: Option<&'a Lease>,
    cancel: Option<CancelProbe>,
    /// The bytes for every service and copy, and the part of them outside the pools.
    funded: u64,
    ordinary: u64,
    pools: Option<&'a DatabaseWork>,
    root: &'a std::path::Path,
    loaded: &'a Loaded,
    repository: std::sync::OnceLock<Option<(std::path::PathBuf, String)>>,
    /// Shows what a service waits for.
    teller: Option<std::sync::Arc<Teller<'a>>>,
}

pub(crate) type Teller<'a> = dyn Fn(Told<'_>) + Send + Sync + 'a;

impl<'a> Grant<'a> {
    pub(crate) fn new(
        loaded: &'a Loaded,
        home: &'a Home,
        project: &'a fastgate_store::ProjectId,
        held: Option<(&'a Lease, Option<&'a DatabaseWork>)>,
    ) -> Self {
        let Some((lease, db)) = held.filter(|_| !loaded.project.resource.is_empty()) else {
            return Self {
                shared: None,
                tickets: Default::default(),
                home,
                project,
                lease: None,
                cancel: None,
                funded: 0,
                ordinary: 0,
                pools: None,
                root: &loaded.root,
                loaded,
                repository: Default::default(),
                teller: None,
            };
        };
        let total = if fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
            // Nothing is split off here, so take what fits beside a cold runner.
            lease
                .memory()
                .saturating_sub(fastgate_queue::MIN_COLD_MEMORY)
        } else {
            lease.external_memory()
        };
        let bytes = match db {
            Some(work)
                if work.resources <= total
                    && work
                        .targets
                        .iter()
                        .all(|t| loaded.config.runs.contains_key(t)) =>
            {
                work.resources
            }
            Some(_) => 0,
            None => total,
        };
        let ordinary = match db {
            Some(work) => work.ordinary_memory(loaded, bytes),
            None => Some(bytes),
        };
        Self {
            shared: None,
            tickets: Default::default(),
            home,
            project,
            lease: Some(lease),
            cancel: Some(lease.cancel_probe()),
            repository: Default::default(),
            teller: None,
            root: &loaded.root,
            loaded,
            pools: db,
            funded: ordinary.map_or(0, |_| bytes),
            ordinary: ordinary.unwrap_or(0),
        }
    }
    pub(crate) fn with_shared(
        mut self,
        shared: Option<&'a fastgate_link::events::Endpoint>,
    ) -> Self {
        self.shared = shared;
        self
    }

    pub(crate) fn telling(mut self, teller: Option<std::sync::Arc<Teller<'a>>>) -> Self {
        self.teller = teller;
        self
    }

    fn tells(&self, told: Told<'_>) {
        if let Some(teller) = &self.teller {
            teller(told);
        }
    }

    fn service_id(&self, name: &str, cost: u64) -> Result<String, String> {
        let (root, prefix) = self
            .repository(self.root)
            .map(|(dir, prefix)| (dir.as_path(), prefix.as_str()))
            .unwrap_or((self.root, ""));
        if let Some(sharing) = super::funding::Sharing::of(self.loaded, name) {
            let lease = self.lease()?;
            let start = sharing?.start(lease.store(), self.project.as_str(), (root, prefix))?;
            let asked = &lease.record().ticket.ask.shared_memory;
            let mut own = asked.iter().filter(|(id, _)| id.starts_with(&start));
            let own = own.find(|(_, bytes)| **bytes == cost);
            let own = own.map(|(id, _)| id.clone());
            return own.ok_or_else(|| "unfunded prepared service".to_owned());
        }
        super::funding::service_id(
            self.lease()?.store(),
            self.project.as_str(),
            (root, prefix),
            name,
            cost,
        )
    }

    fn lease(&self) -> Result<&Lease, String> {
        self.lease
            .filter(|lease| self.funded > 0 && lease.external_memory() > 0)
            .ok_or_else(|| "no container reservation for this worker".into())
    }
}

impl Journal for Grant<'_> {
    fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String> {
        self.change_copy(old, new, None)
    }
}

impl Grant<'_> {
    fn change_copy(
        &self,
        old: Option<&str>,
        new: Option<&str>,
        held: Option<&Entry>,
    ) -> Result<(), String> {
        let lease = self.lease()?;
        let ask = &lease.record().ticket.ask;
        let root = self.home.root().to_str().ok_or("unknown resource home")?;
        let owner = self.owner("command/1")?;
        let entry = Entry::change_receipt(old, new, root, &owner)?;
        if old.is_none() {
            match (&entry.pin, held) {
                (None, None) => {}
                (Some(pin), Some(service))
                    if *pin == fastgate_resources::Pin::for_service(service)?
                        && entry.name == service.name
                        && entry.memory == service.memory => {}
                _ => return Err("a copy must pin the locked generation".into()),
            }
        }
        if let Some(pin) = entry.pin {
            // A service's receipt has the name that people read, which two definitions can share.
            let named = self.loaded.project.resource.contains_key(&entry.name);
            if ask.shared_memory.get(&pin.service) != Some(&entry.memory)
                || named && self.service_id(&entry.name, entry.memory)? != pin.service
            {
                return Err("unfunded prepared service".into());
            }
            let slot = super::funding::pool(&entry.name, &pin.service);
            let limit = ask
                .slots
                .get(&slot)
                .map_or(usize::MAX, |slot| slot.count as usize);
            let prefix = Entry::pin_prefix(&entry.owner.home, &pin.service);
            lease.change_service(&prefix, limit, old, new)
        } else {
            let mut prefix = Entry::home_prefix(root);
            prefix.push('{');
            let kept: u64 = ask.shared_memory.values().sum();
            let limit = self.funded.saturating_sub(kept);
            let size = |handle: &str| {
                let entry = Entry::decode(handle, root, &owner.run, owner.seq).ok()??;
                Some(entry.memory)
            };
            lease.change_service_bytes(&prefix, limit, &size, old, new)
        }
        .map_err(|d| d.cause)
    }
}

impl ResourceGrant for Grant<'_> {
    fn kept(&self, name: &str, cost: u64) -> Result<Option<Box<dyn GenerationGuard + '_>>, String> {
        kept::claim(self, name, cost)
    }

    fn wait_kept(
        &self,
        name: &str,
        cost: u64,
        until: std::time::Instant,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        let key = self.service_id(name, cost)?;
        let id = fastgate_base::RunId::new(&key).map_err(|e| e.cause)?;
        let path = self.lease()?.store().lease_path(&id);
        let Some(file) =
            fastgate_base::fs::regular::open(&path).map_err(|_| "cannot open service lease")?
        else {
            return Ok(());
        };
        fastgate_base::fs::flock::FileLock::exclusive_until(
            file,
            until,
            || {
                if self.cancelled()
                    || cancel.is_some_and(|v| v.load(std::sync::atomic::Ordering::Acquire))
                {
                    Err("service wait cancelled".to_owned())
                } else {
                    Ok(())
                }
            },
            |_| "could not wait for the prepared service".to_owned(),
        )
        .map(drop)
    }

    fn end_older(
        &self,
        name: &str,
        capture: &std::sync::Arc<fastgate_exec::process::capture::Session>,
        limits: (std::time::Instant, &dyn Fn() -> bool),
    ) -> Result<std::time::Duration, fastgate_run::session::ResourceFault> {
        older::end(self, name, capture, limits)
    }

    fn request(
        &self,
        timeout: std::time::Duration,
    ) -> Result<(), fastgate_run::session::ResourceFault> {
        let Some(endpoint) = self.shared else {
            return Ok(());
        };
        let bytes = fastgate_link::events::request::receive(endpoint, timeout)
            .map_err(|_| "could not reach the shared resource owner")?;
        let tickets: Result<Tickets, fastgate_run::session::ResourceFault> =
            serde_json::from_slice(&bytes).map_err(|_| "invalid shared resource reply")?;
        self.tickets
            .set(tickets?)
            .map_err(|_| "duplicate service request".into())
    }

    fn remote(&self) -> bool {
        self.shared.is_some()
    }
    fn memory(&self) -> u64 {
        // Pool copies are already funded for the whole lease. Only the ordinary
        // part can be used again as another target returns its share.
        self.ordinary
    }
    fn pool_copies(&self, name: &str) -> Option<u32> {
        let count = *self.pools?.copies.get(name)?;
        // The pools' charge covers every count they name, or nothing is funded.
        (self.funded > 0).then_some(count)
    }
    fn case_copies(&self) -> u32 {
        // As for the pools: the charge covers the copies it names, or nothing is funded.
        let work = self.pools.filter(|_| self.funded > 0);
        work.map_or(1, |work| work.case_copies.get())
    }
    fn borrowed(&self, name: &str) -> Option<&fastgate_run::session::SharedTicket> {
        self.tickets.get()?.get(name)
    }
    fn owner(&self, engine: &str) -> Result<Owner, String> {
        let registration = self.lease()?.registration();
        let home = self.home.root().to_str().ok_or("unknown resource home")?;
        Ok(Owner::new(
            home,
            engine,
            registration.run.as_str(),
            registration.seq,
        ))
    }
    fn repository(&self, root: &std::path::Path) -> Option<&(std::path::PathBuf, String)> {
        self.repository
            .get_or_init(|| super::funding::repository(root))
            .as_ref()
    }
    fn project(&self) -> &fastgate_store::ProjectId {
        self.project
    }
    fn home(&self) -> &std::path::Path {
        self.home.root()
    }
    fn runner_memory(&self) -> Result<u64, String> {
        Ok(self.lease()?.runner_memory())
    }
    fn probe_check(&self) -> Result<fastgate_run::machine::WorkCheck, String> {
        let lease = self.lease.ok_or("resource inspection needs admission")?;
        Ok(std::sync::Arc::new(lease.capture_check(true, |_| {})))
    }
    fn stop_check(&self) -> Result<fastgate_run::machine::WorkCheck, String> {
        let lease = self.lease.ok_or("resource inspection needs admission")?;
        Ok(std::sync::Arc::new(lease.stop_check()))
    }
    fn scratch(&self, path: &std::path::Path) -> Result<(), String> {
        self.lease
            .ok_or("unadmitted resource capture")?
            .register_scratch(path)
            .map_err(|d| d.cause)
    }
    fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_none_or(|probe| probe.placed().unwrap_or(true))
    }
}
