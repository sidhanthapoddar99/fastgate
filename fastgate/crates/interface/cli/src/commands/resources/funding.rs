//! The selection is already reduced to misses. Count private allocations,
//! including repeat uses of one definition in independent commands.
use super::fault;
use crate::frame::spec::Failure;
use fastgate_diag::Result;
use fastgate_queue::Queue;
use fastgate_run::session::resource_order::{Order, requests};
use fastgate_schedule::{Request, model::Slot};
use fastgate_workspace::config::Loaded;
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::commands) struct Budget {
    pub(in crate::commands) bytes: u64,
    order: Option<(Order, u64)>,
    pools: BTreeMap<String, Slot>,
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
        budget.pools = pools;
        Ok(budget)
    }

    fn copy_slots(
        loaded: &Loaded,
        claims: &[(
            fastgate_workspace::config::JobId,
            fastgate_run::session::resource_order::Claim,
        )],
    ) -> BTreeMap<String, Slot> {
        let mut pools = BTreeMap::<String, Slot>::new();
        for (_, claim) in claims {
            for name in claim.shared.iter().chain(claim.limited.keys()) {
                let spec = &loaded.project.resource[name].value;
                let Some(limit) = &spec.max_copies else {
                    continue;
                };
                let slot = pools.entry(name.clone()).or_insert(Slot {
                    capacity: limit.value.get(),
                    count: 0,
                    per_thread: false,
                });
                // A shared service uses one copy even with several clients.
                let count = spec.copy_count();
                if slot.count == 0
                    || !claim.shared.contains(name) && slot.capacity - slot.count >= count
                {
                    slot.count += count;
                }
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
        for (name, slot) in &self.pools {
            let key = format!("resource:{}:{name}", request.project);
            if request.ask.slots.insert(key, *slot).is_some() {
                return Err(fault("duplicate resource slot request").into());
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
