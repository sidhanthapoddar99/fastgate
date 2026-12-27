//! Shared ownership across a run, whether workers are local or supervised separately.
use super::{
    SharedService, SharedTicket,
    order::{self, Claims},
};
use crate::session::{ResourceFault, ResourceGrant};
use fastgate_base::sync::lock;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use fastgate_workspace::config::{JobId, Loaded, keys::resource::Share};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

struct Slot {
    name: String,
    order: AtomicUsize,
    readiness: Duration,
    cancel: AtomicBool,
    service: Mutex<Option<Result<SharedService, ResourceFault>>>,
}

#[derive(Clone)]
pub struct SharedRequest {
    sequence: Arc<AtomicUsize>,
    slots: Vec<Arc<Slot>>,
    lifetime: Duration,
}

impl SharedRequest {
    pub fn lost(&self) -> bool {
        lost(&self.slots)
    }

    /// Workers request services only after their own prerequisites and
    /// cache decision. Hold just one startup lock at a time.
    pub fn acquire(
        self,
        loaded: &Loaded,
        parent: Option<&fastgate_exec::isolation::Unit>,
        grant: &dyn ResourceGrant,
    ) -> Result<BTreeMap<String, SharedTicket>, ResourceFault> {
        let mut tickets = BTreeMap::new();
        for slot in self.slots {
            let mut service = lock(&slot.service);
            if slot.cancel.load(Ordering::Acquire) {
                return Err("shared service was cancelled".into());
            }
            let result = service.get_or_insert_with(|| {
                let until = Instant::now()
                    .checked_add(self.lifetime)
                    .ok_or("resource deadline overflow")?;
                // Reserve an order only when the worker actually requests a
                // start. Earlier reservations can be skipped or blocked.
                let order = self.sequence.fetch_add(1, Ordering::Relaxed);
                slot.order.store(order, Ordering::Release);
                SharedService::start(
                    loaded,
                    &slot.name,
                    grant,
                    parent,
                    (until, slot.readiness),
                    order,
                    &slot.cancel,
                )
            });
            let live = result.as_ref().map_err(Clone::clone)?;
            if live.lost() {
                return Err(live
                    .lost_fault(grant)
                    .within(|why| format!("shared resource {}: {why}", slot.name)));
            }
            tickets.insert(slot.name.clone(), live.ticket());
        }
        Ok(tickets)
    }
}

#[derive(Default)]
pub struct RunServices {
    claims: Option<Claims>,
    live: Vec<Arc<Slot>>,
    sequence: Arc<AtomicUsize>,
    lifetime: Duration,
    readiness: BTreeMap<String, Duration>,
    uncertain: bool,
}

impl RunServices {
    pub fn new(
        loaded: &Loaded,
        jobs: impl Iterator<Item = JobId>,
        memory: u64,
        fixed: bool,
        filter: Option<&crate::contract::Filter>,
    ) -> Result<Self, String> {
        if !loaded
            .project
            .resource
            .values()
            .any(|s| s.value.share == Share::Run || s.value.release.is_some())
        {
            return Ok(Self::default());
        }
        let mut lifetime = Duration::ZERO;
        let selected = order::requests(
            loaded,
            jobs.inspect(|id| {
                lifetime = lifetime.saturating_add(loaded.config.runs[id.run_name()].timeout);
            }),
            filter,
        );
        if !selected
            .iter()
            .any(|(_, claim)| !claim.shared.is_empty() || !claim.warm.is_empty())
        {
            return Ok(Self::default());
        }
        let mut readiness = BTreeMap::new();
        for (id, claim) in &selected {
            for name in claim.shared.keys() {
                let max = readiness.entry(name.clone()).or_insert(Duration::ZERO);
                *max = (*max).max(loaded.config.runs[id.run_name()].timeout);
            }
        }
        let claims = Claims::new(selected, memory, fixed)?;
        Ok(Self {
            claims: Some(claims),
            lifetime,
            readiness,
            ..Default::default()
        })
    }

    pub fn includes(&self, id: &JobId) -> bool {
        self.claims.as_ref().is_some_and(|c| c.includes(id))
    }
    pub fn active(&self) -> bool {
        self.claims.is_some()
    }
    pub fn ready(&self) -> BTreeSet<JobId> {
        if self.uncertain {
            return BTreeSet::new();
        }
        self.claims
            .as_ref()
            .map(|c| c.ready().into_iter().collect())
            .unwrap_or_default()
    }
    /// Why the leaves that `allows` refuses wait.
    pub fn stop(&self) -> Option<order::Stop> {
        self.claims.as_ref().and_then(Claims::stop)
    }
    pub fn allows(&self, id: &JobId, allowed: &BTreeSet<JobId>) -> bool {
        self.claims
            .as_ref()
            .is_none_or(|c| !c.includes(id) || allowed.contains(id))
    }

    pub fn claim(&mut self, loaded: &Loaded, id: &JobId) -> Result<Option<SharedRequest>, String> {
        let Some(claims) = &mut self.claims else {
            return Ok(None);
        };
        if !claims.includes(id) {
            return Ok(None);
        }
        if self.uncertain {
            return Err("a previous resource borrower may still be live".into());
        }
        claims.begin(id)?;
        let mut slots = Vec::new();
        for name in loaded.resource_closure(&loaded.config.runs[id.run_name()].resources) {
            if loaded.project.resource[&name].value.share != Share::Run {
                continue;
            }
            if let Some(slot) = self.live.iter().find(|s| s.name == name) {
                slots.push(slot.clone());
                continue;
            }
            let slot = Arc::new(Slot {
                readiness: self.readiness[&name],
                name,
                order: AtomicUsize::default(),
                cancel: AtomicBool::new(false),
                service: Mutex::default(),
            });
            self.live.push(slot.clone());
            slots.push(slot);
        }
        Ok((!slots.is_empty()).then_some(SharedRequest {
            slots,
            sequence: self.sequence.clone(),
            lifetime: self.lifetime,
        }))
    }

    pub fn lost(&self) -> bool {
        lost(&self.live)
    }

    /// Every still-live shared copy of this job. A supervised process has no
    /// cleanup receipt that could prove its health after the owner died.
    /// Called after a successful release, so an empty set means all its
    /// services have already ended cleanly in this process.
    pub fn pending_copies(
        &self,
        loaded: &Loaded,
        id: &JobId,
    ) -> Option<BTreeSet<fastgate_base::RunId>> {
        if self.uncertain {
            return None;
        }
        let names = loaded.resource_closure(&loaded.config.runs[id.run_name()].resources);
        let mut copies = BTreeSet::new();
        for slot in self.live.iter().filter(|s| names.contains(&s.name)) {
            let state = lock(&slot.service);
            let service = state.as_ref()?.as_ref().ok()?;
            let workers = &service.workers;
            if !workers.servers.is_empty()
                || workers.held.is_empty()
                || workers.uncertain.load(Ordering::Acquire)
            {
                return None;
            }
            for entry in &workers.held {
                entry.pin.as_ref()?;
                copies.insert(entry.token.clone());
            }
        }
        Some(copies)
    }

    pub fn cancel(&self) {
        for slot in &self.live {
            slot.cancel.store(true, Ordering::Release);
        }
    }

    pub fn release(
        &mut self,
        grant: &dyn ResourceGrant,
        id: &JobId,
        gone: bool,
    ) -> Result<(), ResourceFault> {
        let Some(claims) = &mut self.claims else {
            return Ok(());
        };
        if !gone {
            // Keep both private places and shared dependencies pinned.
            // The graph must close admission even without fail-fast.
            self.uncertain = true;
            return Err("resource borrower retirement is unconfirmed".into());
        }
        let last = claims.remove(id);
        self.retire(grant, |name| last.contains(name))
    }

    pub fn close(&mut self, grant: &dyn ResourceGrant, safe: bool) -> Result<(), ResourceFault> {
        self.uncertain |= !safe;
        self.retire(grant, |_| true)
    }

    fn retire(
        &mut self,
        grant: &dyn ResourceGrant,
        ready: impl Fn(&String) -> bool,
    ) -> Result<(), ResourceFault> {
        let mut failures = Vec::new();
        let mut closing = Vec::new();
        for index in (0..self.live.len()).rev() {
            if !ready(&self.live[index].name) {
                continue;
            }
            let slot = self.live.remove(index);
            slot.cancel.store(true, Ordering::Release);
            closing.push(slot);
        }
        let mut acquired = Vec::new();
        for slot in closing {
            if let Some(Ok(service)) = lock(&slot.service).take() {
                acquired.push((
                    slot.order.load(Ordering::Acquire),
                    slot.name.clone(),
                    service,
                ));
            }
        }
        acquired.sort_unstable_by_key(|(order, ..)| std::cmp::Reverse(*order));
        for (_, name, service) in acquired {
            if let Err(why) = service.retire(grant, !self.uncertain) {
                failures.push(why.within(|why| format!("shared resource {name}: {why}")));
            }
        }
        ResourceFault::any(failures)
    }
}

fn lost(slots: &[Arc<Slot>]) -> bool {
    slots.iter().any(|slot| {
        slot.service
            .try_lock()
            .is_ok_and(|state| matches!(&*state, Some(Ok(s)) if s.lost()))
    })
}
