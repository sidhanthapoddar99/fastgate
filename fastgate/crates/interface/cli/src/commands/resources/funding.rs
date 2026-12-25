//! The selection is already reduced to misses. Count private allocations,
//! including repeat uses of one definition in independent commands.
use super::fault;
use crate::frame::spec::Failure;
use fastgate_diag::Result;
use fastgate_queue::{Lease, Queue};
use fastgate_run::session::resource_order::{Claim, Order, requests, selected};
use fastgate_schedule::{Request, model::Slot};
use fastgate_workspace::config::{JobId, Loaded, RunKind};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
mod cases;
mod shared;
pub(super) use shared::Sharing;

pub(super) fn repository(root: &Path) -> Option<(PathBuf, String)> {
    let repo = fastgate_workspace::git::Repo::open(root).ok()?;
    Some((repo.common_dir().ok()?, repo.prefix))
}

/// This name only reserves capacity. A live handoff must independently
/// confirm the inputs, identity, owner and health of the prepared service.
pub(super) fn service_id(
    store: &fastgate_queue::Store,
    project: &str,
    scope: (&Path, &str),
    name: &str,
    bytes: u64,
) -> std::result::Result<String, String> {
    let data = serde_json::to_vec(&("service/1", store.kept(), project, scope, name, bytes))
        .map_err(|_| "cannot identify service reservation")?;
    Ok(fastgate_base::hex::encode(Sha256::digest(data)))
}

pub(super) fn pool(name: &str, id: &str) -> String {
    format!("resource:{name}:{id}")
}

/// The largest size that every charge of the run's own `claims` is a multiple of. A grant is
/// rounded down to it, because what is left over holds no further copy.
fn step(claims: &[(JobId, Claim)]) -> u64 {
    fn common(a: u64, b: u64) -> u64 {
        if b == 0 { a } else { common(b, a % b) }
    }
    let sizes = claims.iter().flat_map(|(_, claim)| {
        let services = claim.shared.values().chain(claim.warm.values());
        services.copied().chain([claim.private])
    });
    sizes.fold(0, common).max(1)
}

/// What a run waits a while for when earlier runs show that its runner needs `runner`, beside
/// `services`. 0 when nothing shows it, or when `ceiling` leaves too little room to wait for it.
pub(in crate::commands) fn known_least(runner: u64, services: u64, ceiling: u64) -> u64 {
    // Where services share the run's own cap, the cap that stopped a run counted them already.
    let services = if fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
        0
    } else {
        services
    };
    let least = runner.saturating_add(services);
    if runner > 0 && fastgate_queue::worth_waiting(least, ceiling) {
        least
    } else {
        0
    }
}

/// What the runner of `jobs` needs to be of use: one test process of the largest kind, and for a
/// Rust target one compiler job, which holds a test process too. 0 where neither has a known size.
fn useful(loaded: &Loaded, jobs: &[JobId]) -> u64 {
    let least = |id: &JobId| {
        let run = &loaded.config.runs[id.run_name()];
        let job = match run.kind {
            RunKind::Rust(_) => fastgate_lang_rust::jobs::JOB_BYTES,
            _ => 0,
        };
        crate::languages::case_bytes(run).max(job)
    };
    jobs.iter().map(least).max().unwrap_or(0)
}

#[derive(Default)]
pub(in crate::commands) struct Budget {
    pub(in crate::commands) bytes: u64,
    /// The order, and the size that every charge in it is a multiple of.
    order: Option<(Order, u64)>,
    /// What the runner needs to be of use. The run waits until that is free beside its services, and
    /// the services leave it when they can run one after another.
    useful: u64,
    /// Each kept service: its charge and the places for its copies, when they are limited.
    pools: BTreeMap<String, (u64, Option<Slot>)>,
    cases: cases::Cases,
}

/// What a run's services take of its grant.
pub(in crate::commands) struct Share {
    pub(in crate::commands) bytes: u64,
    /// How many cases of one target may each hold services of their own at once.
    pub(in crate::commands) case_copies: NonZeroU32,
}

impl Budget {
    pub(in crate::commands) fn selected(
        loaded: &Loaded,
        names: &[String],
        filter: Option<&fastgate_run::contract::Filter>,
    ) -> Result<Self> {
        if loaded.project.resource.is_empty() {
            return Ok(Self::default());
        }
        let jobs = names.iter().flat_map(|name| {
            loaded
                .config
                .graph
                .leaves(name)
                .into_iter()
                .flatten()
                .map(|leaf| leaf.id.clone())
        });
        let jobs: Vec<_> = jobs.filter(|id| selected(loaded, id, filter)).collect();
        let useful = useful(loaded, &jobs);
        let cases = cases::Cases::of(loaded, &jobs);
        let claims = requests(loaded, jobs.into_iter(), filter, 1);
        super::portable::check(loaded, claims.iter().map(|(id, _)| id))?;
        let pools = Self::copy_slots(loaded, &claims);
        let mut budget = if claims
            .iter()
            .any(|(_, claim)| !claim.shared.is_empty() || !claim.warm.is_empty())
        {
            let step = step(&claims);
            let order = Order::plan(claims, false).map_err(|why| fault(why).boxed())?;
            Self {
                bytes: order.parallel,
                order: Some((order, step)),
                ..Default::default()
            }
        } else {
            Self::for_copies(claims.into_iter().map(|(_, claim)| claim.private))?
        };
        budget.useful = useful;
        budget.cases = cases;
        budget.pools = pools;
        Ok(budget)
    }

    fn copy_slots(
        loaded: &Loaded,
        claims: &[(JobId, Claim)],
    ) -> BTreeMap<String, (u64, Option<Slot>)> {
        let mut pools = BTreeMap::new();
        let mut units = BTreeMap::new();
        for (_, claim) in claims {
            for (name, bytes) in &claim.warm {
                let spec = &loaded.project.resource[name].value;
                let (_, entry) = pools.entry(name.clone()).or_insert_with(|| {
                    let slot = spec.max_copies.as_ref().map(|limit| Slot {
                        capacity: limit.value.get(),
                        count: 0,
                    });
                    (*bytes, slot)
                });
                if let Some(slot) = entry {
                    let count = claim.limited.get(name).map_or(1, |(n, _)| *n);
                    if slot.count == 0 || !claim.shared.contains_key(name) {
                        // Equal batches can only use a multiple of their size.
                        // Different case widths can also fill the remainder.
                        let unit = units.entry(name).or_insert(count);
                        if *unit != count {
                            *unit = 1;
                        }
                        slot.count = slot.count.saturating_add(count).min(slot.capacity);
                    }
                }
            }
        }
        for (name, unit) in units {
            if let Some((_, Some(slot))) = pools.get_mut(name) {
                slot.count -= slot.count % unit;
            }
        }
        pools
    }

    /// The budget of jobs that share no service: the bytes of each one's private copies.
    pub(super) fn for_copies(copies: impl IntoIterator<Item = u64>) -> Result<Self> {
        let bytes = copies
            .into_iter()
            .try_fold(0u64, |sum, n| sum.checked_add(n))
            .ok_or_else(|| fault("container memory exceeds the supported range").boxed())?;
        Ok(Self {
            bytes,
            ..Default::default()
        })
    }

    pub(in crate::commands) fn minimum(&self) -> u64 {
        self.order
            .as_ref()
            .map_or(self.bytes, |(order, step)| order.minimum(*step))
    }

    /// The least a runner that asks for `minimum` gets beside the services: no less than the
    /// smallest cold runner the queue accepts.
    fn least_runner(minimum: u64) -> u64 {
        minimum.max(fastgate_queue::MIN_COLD_MEMORY)
    }

    pub(in crate::commands) fn fit(&self, grant: u64) -> Result<u64> {
        self.fit_after(grant, 0)
    }

    /// The part of `grant` for the services, beside a runner that takes at least `minimum`. They
    /// run side by side only while that leaves the runner enough to be of use. A runner that gets
    /// less starts nothing, while services that run one after another only take longer.
    pub(in crate::commands) fn fit_after(&self, grant: u64, minimum: u64) -> Result<u64> {
        if let Some((order, step)) = &self.order {
            let least = Self::least_runner(minimum);
            let beside = |runner: u64| {
                let room = grant.saturating_sub(runner);
                room - room % step
            };
            let mut available = beside(least.max(self.useful));
            if order.check(available).is_err() {
                available = beside(least);
                order.check(available).map_err(|why| fault(why).boxed())?;
                if self.useful > least {
                    available = order.minimum(*step);
                }
            }
            Ok(self.bytes.min(available))
        } else {
            Ok(self.bytes)
        }
    }

    /// The services' part of what `lease` holds, beside a runner that takes at least `minimum`.
    /// Services that do not all fit side by side leave no room for more cases.
    pub(in crate::commands) fn share(&self, lease: &Lease, minimum: u64) -> Result<Share> {
        let memory = lease.memory();
        let bytes = self.fit_after(memory, minimum)?;
        let more = if bytes < self.bytes {
            0
        } else {
            // A run that starts on few threads can still get the others.
            let threads = lease.record().width_limit(memory);
            let room = memory.saturating_sub(minimum);
            self.cases.more(room, bytes, threads)
        };
        Ok(Share {
            bytes: bytes + self.cases.bytes(more),
            case_copies: NonZeroU32::MIN.saturating_add(more),
        })
    }

    pub(in crate::commands) fn runner(&self, grant: u64) -> Result<u64> {
        grant
            .checked_sub(self.fit(grant)?)
            .filter(|n| *n > 0)
            .ok_or_else(|| fault("container resources leave no room for the runner").boxed())
    }

    pub(in crate::commands) fn require(
        &self,
        loaded: &Loaded,
        request: &mut Request,
        queue: &Queue,
        minimum: u64,
    ) -> std::result::Result<(), Failure> {
        if !self.pools.is_empty() {
            let (dir, prefix) =
                repository(&loaded.root).unwrap_or_else(|| (loaded.root.clone(), String::new()));
            let scope = (dir.as_path(), prefix.as_str());
            for (name, (bytes, slot)) in &self.pools {
                let id = match Sharing::of(loaded, name) {
                    Some(sharing) => {
                        let sharing = sharing.map_err(fault)?;
                        sharing.reserve(&queue.store, &request.project, scope, *bytes)
                    }
                    None => service_id(&queue.store, &request.project, scope, name, *bytes),
                };
                let id = id.map_err(fault)?;
                if request
                    .ask
                    .shared_memory
                    .insert(id.clone(), *bytes)
                    .is_some()
                {
                    return Err(fault("duplicate prepared service").into());
                }
                if let Some(slot) = slot
                    && request.ask.slots.insert(pool(name, &id), *slot).is_some()
                {
                    return Err(fault("duplicate resource slot request").into());
                }
            }
        }
        if self.bytes == 0 {
            return Ok(());
        }
        let (threads, ceiling) = queue.stable_capacity(request)?;
        if self.order.is_some() {
            self.fit_after(ceiling, minimum)?;
        } else {
            self.runner(ceiling)?;
        }
        request.ask.add_memory(self.bytes, ceiling);
        if let Some(growth) = &mut request.ask.grow {
            // The run waits for no more copies than its first.
            let most = threads.min(request.ask.threads_max);
            let more = self.cases.bytes(most.saturating_sub(1));
            // What its threads bring is the runner's, so all that the services take comes on top.
            // Worker pools counted the least of it already.
            let counted = if minimum == 0 { 0 } else { self.minimum() };
            let services = self.bytes.saturating_sub(counted);
            growth.base = growth
                .base
                .saturating_add(services)
                .saturating_add(more.min(ceiling / 2));
        }
        // Worker pools counted these services in their own numbers already, and an ask with a kept
        // service gets no less than it asks for.
        if minimum == 0
            && self.pools.is_empty()
            && let Some(growth) = &mut request.ask.grow
        {
            growth.min_memory = self.least(ceiling).min(request.ask.memory);
            growth.known = known_least(growth.known, self.bytes, ceiling);
        }
        Ok(())
    }

    pub(in crate::commands) fn has_pools(&self) -> bool {
        !self.pools.is_empty()
    }

    /// Whether `lease` and `ordinary` already reserve every service and pool this budget needs.
    pub(in crate::commands) fn covered_by(
        &self,
        loaded: &Loaded,
        project: &fastgate_store::ProjectId,
        lease: &Lease,
        ordinary: u64,
    ) -> std::result::Result<bool, Failure> {
        if self.bytes == 0 && self.pools.is_empty() {
            return Ok(true);
        }
        if !fastgate_exec::isolation::host::COPIES_SHARE_GRANT && lease.external_memory() == 0 {
            return Ok(false);
        }
        if ordinary < self.minimum() {
            return Ok(false);
        }
        if self.pools.is_empty() {
            return Ok(true);
        }
        self.pools_covered(loaded, project, lease)
    }

    fn pools_covered(
        &self,
        loaded: &Loaded,
        project: &fastgate_store::ProjectId,
        lease: &Lease,
    ) -> std::result::Result<bool, Failure> {
        let ask = &lease.record().ticket.ask;
        let (dir, prefix) =
            repository(&loaded.root).unwrap_or_else(|| (loaded.root.clone(), String::new()));
        let scope = (dir.as_path(), prefix.as_str());
        for (name, (bytes, slot)) in &self.pools {
            let reserved = match Sharing::of(loaded, name) {
                Some(sharing) => {
                    let start = sharing
                        .map_err(fault)?
                        .start(lease.store(), project.as_str(), scope)
                        .map_err(fault)?;
                    ask.shared_memory
                        .iter()
                        .find(|(id, _)| id.starts_with(&start))
                        .map(|(id, b)| (id.clone(), *b))
                }
                None => {
                    let id = service_id(lease.store(), project.as_str(), scope, name, *bytes)
                        .map_err(fault)?;
                    ask.shared_memory.get(&id).map(|b| (id, *b))
                }
            };
            let Some((id, _)) = reserved.filter(|(_, b)| *b >= *bytes) else {
                return Ok(false);
            };
            if let Some(slot) = slot
                && ask
                    .slots
                    .get(&pool(name, &id))
                    .is_none_or(|g| g.count < slot.count)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The least the run can do anything with. The queue may start an ask it sized itself on less
    /// than the ask, but no container shrinks with it.
    fn least(&self, ceiling: u64) -> u64 {
        let beside = |runner: u64| self.minimum().saturating_add(runner);
        let useful = Some(beside(self.useful)).filter(|least| *least < ceiling);
        beside(Self::least_runner(0)).max(useful.unwrap_or(0))
    }
}

#[cfg(test)]
mod tests;
