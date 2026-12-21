//! Shared ownership across a run, whether workers are local or supervised separately.
use super::{
    SharedService, SharedTicket,
    order::{self, Claims},
};
use crate::session::ResourceGrant;
use fastgate_base::sync::lock;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use fastgate_workspace::config::{JobId, Loaded, keys::resource::Share};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

struct Slot {
    name: String,
    order: usize,
    readiness: Duration,
    cancel: AtomicBool,
    service: Mutex<Option<Result<SharedService, String>>>,
}

pub struct SharedRequest {
    slots: Vec<Arc<Slot>>,
    lifetime: Duration,
}

impl SharedRequest {
    /// Workers request services only after their own prerequisites and
    /// cache decision. Hold just one startup lock at a time.
    pub fn acquire(
        self,
        loaded: &Loaded,
        parent: Option<&fastgate_exec::isolation::Unit>,
        grant: &dyn ResourceGrant,
    ) -> Result<BTreeMap<String, SharedTicket>, String> {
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
                SharedService::start(
                    loaded,
                    &slot.name,
                    grant,
                    parent,
                    (until, slot.readiness),
                    slot.order,
                    &slot.cancel,
                )
            });
            let live = result.as_ref().map_err(Clone::clone)?;
            if live.lost() {
                return Err(format!(
                    "shared resource {} exited before launch",
                    slot.name
                ));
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
    order: usize,
    lifetime: Duration,
    readiness: BTreeMap<String, Duration>,
    uncertain: bool,
}

impl RunServices {
    pub fn new(
        loaded: &Loaded,
        jobs: impl Iterator<Item = JobId>,
        slots: usize,
        fixed: bool,
    ) -> Result<Self, String> {
        if !loaded
            .project
            .resource
            .values()
            .any(|s| s.value.share == Share::Run)
        {
            return Ok(Self::default());
        }
        let mut lifetime = Duration::ZERO;
        let selected = order::requests(
            loaded,
            jobs.inspect(|id| {
                lifetime = lifetime.saturating_add(loaded.config.runs[id.run_name()].timeout);
            }),
        );
        if !selected.iter().any(|(_, claim)| !claim.shared.is_empty()) {
            return Ok(Self::default());
        }
        let mut readiness = BTreeMap::new();
        for (id, claim) in &selected {
            for name in &claim.shared {
                let max = readiness.entry(name.clone()).or_insert(Duration::ZERO);
                *max = (*max).max(loaded.config.runs[id.run_name()].timeout);
            }
        }
        let claims = Claims::new(selected, slots, fixed)?;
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
        self.claims
            .as_ref()
            .map(|c| c.ready().into_iter().collect())
            .unwrap_or_default()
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
        claims.begin(id)?;
        let mut slots = Vec::new();
        for name in &loaded.config.runs[id.run_name()].resources {
            if loaded.project.resource[name].value.share != Share::Run {
                continue;
            }
            if let Some(slot) = self.live.iter().find(|s| &s.name == name) {
                slots.push(slot.clone());
                continue;
            }
            let slot = Arc::new(Slot {
                name: name.clone(),
                order: self.order,
                readiness: self.readiness[name],
                cancel: AtomicBool::new(false),
                service: Mutex::default(),
            });
            self.order += 1;
            self.live.push(slot.clone());
            slots.push(slot);
        }
        Ok((!slots.is_empty()).then_some(SharedRequest {
            slots,
            lifetime: self.lifetime,
        }))
    }

    pub fn lost(&self) -> bool {
        self.live.iter().any(|slot| {
            slot.service
                .try_lock()
                .is_ok_and(|state| matches!(&*state, Some(Ok(s)) if s.lost()))
        })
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
    ) -> Result<(), String> {
        let Some(claims) = &mut self.claims else {
            return Ok(());
        };
        self.uncertain |= !gone;
        let last = claims.remove(id);
        self.retire(grant, |name| last.contains(name))
    }

    pub fn close(&mut self, grant: &dyn ResourceGrant, safe: bool) -> Result<(), String> {
        self.uncertain |= !safe;
        self.retire(grant, |_| true)
    }

    fn retire(
        &mut self,
        grant: &dyn ResourceGrant,
        ready: impl Fn(&String) -> bool,
    ) -> Result<(), String> {
        let mut failures = Vec::new();
        for index in (0..self.live.len()).rev() {
            if !ready(&self.live[index].name) {
                continue;
            }
            let slot = self.live.remove(index);
            slot.cancel.store(true, Ordering::Release);
            if let Some(Ok(service)) = lock(&slot.service).take()
                && let Err(why) = service.retire(grant, !self.uncertain)
            {
                failures.push(format!("shared resource {}: {why}", slot.name));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join(". "))
        }
    }
}
