//! The selection is already reduced to misses. Count private allocations,
//! including repeat uses of one definition in independent commands.
use super::fault;
use crate::commands::run::selected_leaves;
use crate::frame::spec::Failure;
use fastgate_diag::Result;
use fastgate_queue::Queue;
use fastgate_run::session::resource_order::{Order, requests};
use fastgate_schedule::Request;
use fastgate_workspace::config::{Loaded, keys::resource::Share};

#[derive(Default)]
pub(in crate::commands) struct Budget {
    pub(in crate::commands) bytes: u64,
    order: Option<(Order, u64)>,
}

impl Budget {
    pub(in crate::commands) fn selected(loaded: &Loaded, names: &[String]) -> Result<Self> {
        if loaded.project.resource.is_empty() {
            return Ok(Self::default());
        }
        if loaded
            .project
            .resource
            .values()
            .any(|r| r.value.share == Share::Run)
        {
            let selected = names.iter().flat_map(|name| {
                loaded
                    .config
                    .graph
                    .leaves(name)
                    .into_iter()
                    .flatten()
                    .map(|leaf| leaf.id.clone())
            });
            let claims = requests(loaded, selected);
            if claims.iter().any(|(_, claim)| !claim.shared.is_empty()) {
                let order = Order::plan(claims, false).map_err(|why| fault(why).boxed())?;
                let each = loaded.container_memory();
                let mut budget = Self::for_counts([order.parallel], each)?;
                budget.order = Some((order, each));
                return Ok(budget);
            }
        }
        let counts = selected_leaves(&loaded.config, names)
            .map(|(name, _)| loaded.config.runs[name].resources.len());
        Self::for_counts(counts, loaded.container_memory())
    }

    pub(super) fn for_counts(counts: impl IntoIterator<Item = usize>, each: u64) -> Result<Self> {
        let count = counts
            .into_iter()
            .try_fold(0u64, |sum, n| sum.checked_add(n as u64));
        let bytes = count
            .and_then(|n| n.checked_mul(each))
            .ok_or_else(|| fault("container memory exceeds the supported range").boxed())?;
        Ok(Self { bytes, order: None })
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
