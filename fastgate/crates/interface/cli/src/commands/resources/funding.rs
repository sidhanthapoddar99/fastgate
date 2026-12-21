//! The selection is already reduced to misses. Count private allocations,
//! including repeat uses of one definition in independent commands.
use super::fault;
use crate::frame::spec::Failure;
use fastgate_diag::Result;
use fastgate_queue::Queue;
use fastgate_run::session::resource_order::{Order, requests};
use fastgate_schedule::{Request, model::Slot};
use fastgate_workspace::config::Loaded;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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

#[derive(Default)]
pub(in crate::commands) struct Budget {
    pub(in crate::commands) bytes: u64,
    order: Option<(Order, u64)>,
    pools: BTreeMap<String, Option<Slot>>,
    root: PathBuf,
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
        let selected = names.iter().flat_map(|name| {
            loaded
                .config
                .graph
                .leaves(name)
                .into_iter()
                .flatten()
                .map(|leaf| leaf.id.clone())
        });
        let claims = requests(loaded, selected, filter);
        super::portable::check(loaded, claims.iter().map(|(id, _)| id))?;
        let pools = Self::copy_slots(loaded, &claims);
        let mut budget = if claims
            .iter()
            .any(|(_, claim)| !claim.shared.is_empty() || !claim.warm.is_empty())
        {
            let order = Order::plan(claims, false).map_err(|why| fault(why).boxed())?;
            let each = loaded.container_memory();
            let mut budget = Self::for_counts([order.parallel], each)?;
            budget.order = Some((order, each));
            budget
        } else {
            let counts = claims.into_iter().map(|(_, claim)| claim.private);
            Self::for_counts(counts, loaded.container_memory())?
        };
        if !pools.is_empty() {
            budget.root = loaded.root.clone();
        }
        budget.pools = pools;
        Ok(budget)
    }

    fn copy_slots(
        loaded: &Loaded,
        claims: &[(
            fastgate_workspace::config::JobId,
            fastgate_run::session::resource_order::Claim,
        )],
    ) -> BTreeMap<String, Option<Slot>> {
        let mut pools = BTreeMap::new();
        let mut units = BTreeMap::new();
        for (_, claim) in claims {
            for name in &claim.warm {
                let spec = &loaded.project.resource[name].value;
                let entry = pools.entry(name.clone()).or_insert_with(|| {
                    spec.max_copies.as_ref().map(|limit| Slot {
                        capacity: limit.value.get(),
                        count: 0,
                        per_thread: false,
                    })
                });
                if let Some(slot) = entry {
                    let count = claim.limited.get(name).map_or(1, |(n, _)| *n);
                    if slot.count == 0 || !claim.shared.contains(name) {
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
            if let Some(Some(slot)) = pools.get_mut(name) {
                slot.count -= slot.count % unit;
            }
        }
        pools
    }

    pub(super) fn for_counts(counts: impl IntoIterator<Item = usize>, each: u64) -> Result<Self> {
        let count = counts
            .into_iter()
            .try_fold(0u64, |sum, n| sum.checked_add(n as u64));
        let bytes = count
            .and_then(|n| n.checked_mul(each))
            .ok_or_else(|| fault("container memory exceeds the supported range").boxed())?;
        Ok(Self {
            bytes,
            ..Default::default()
        })
    }

    pub(in crate::commands) fn minimum(&self) -> u64 {
        self.order
            .as_ref()
            .map_or(self.bytes, |(order, each)| order.minimum() as u64 * each)
    }

    pub(in crate::commands) fn fit(&self, grant: u64) -> Result<u64> {
        self.fit_after(grant, 0)
    }

    pub(in crate::commands) fn fit_after(&self, grant: u64, minimum: u64) -> Result<u64> {
        if let Some((order, each)) = &self.order {
            // Keep at least the smallest cold runner accepted by the queue.
            let available = (grant.saturating_sub(minimum.max(fastgate_queue::MIN_COLD_MEMORY))
                / each) as usize;
            order.check(available).map_err(|why| fault(why).boxed())?;
            Ok(self.bytes.min((available as u64) * each))
        } else {
            Ok(self.bytes)
        }
    }

    pub(in crate::commands) fn runner(&self, grant: u64) -> Result<u64> {
        grant
            .checked_sub(self.fit(grant)?)
            .filter(|n| *n > 0)
            .ok_or_else(|| fault("container resources leave no room for the runner").boxed())
    }

    pub(in crate::commands) fn require(
        &self,
        request: &mut Request,
        queue: &Queue,
        minimum: u64,
    ) -> std::result::Result<(), Failure> {
        if !self.pools.is_empty()
            && let Some((_, each)) = &self.order
        {
            let (dir, prefix) =
                repository(&self.root).unwrap_or_else(|| (self.root.clone(), String::new()));
            for (name, slot) in &self.pools {
                let id = service_id(&queue.store, &request.project, (&dir, &prefix), name, *each)
                    .map_err(fault)?;
                if request
                    .ask
                    .shared_memory
                    .insert(id.clone(), *each)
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
        let (_, ceiling) = queue.stable_capacity(request)?;
        if self.order.is_some() {
            self.fit_after(ceiling, minimum)?;
        } else {
            self.runner(ceiling)?;
        }
        request.ask.memory = request.ask.memory.saturating_add(self.bytes).min(ceiling);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
