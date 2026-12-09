//! Sizing a request with no config in sight: the plain resource ask, a share's cap from its
//! amounts, the ceilings a budget sets, and the cycle that sizes a request from its workload's
//! measured runs. The caller turns its config into these inputs.

use crate::Request;
use crate::history::WorkloadHistory;
use crate::model::{Ask, Budget, Cap};
use crate::store::Store;
use fastgate_base::amount::Amount;

impl Ask {
    /// A resource-only ask, before a caller adds tool-specific claims.
    pub fn resources(threads_max: u32, memory: u64) -> Self {
        Self {
            threads_min: 1,
            threads_max,
            memory,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        }
    }

    /// Funds up to `leaves` leaves side by side, one per thread of `threads`, each with the memory
    /// asked now, plus 256 MiB, and never more than `room`.
    pub fn fund_leaves(&mut self, leaves: usize, threads: u32, room: u64) {
        let parallel = (leaves as u64).min(u64::from(threads)).max(1);
        self.memory = self
            .memory
            .saturating_mul(parallel)
            .saturating_add(256 << 20)
            .min(room);
    }
}

impl Cap {
    /// A share's cap from its CPU and memory amounts: a count is absolute, a percentage stays
    /// relative to the budget admission picks.
    pub fn from_amounts(threads: Option<Amount>, memory: Option<Amount>) -> Self {
        let mut cap = Self::default();
        match threads {
            Some(Amount::Count(n)) => cap.threads = Some(u32::try_from(n).unwrap_or(u32::MAX)),
            Some(Amount::Percent(n)) => cap.threads_percent = Some(n),
            None => {}
        }
        match memory {
            Some(Amount::Count(n)) => cap.memory = Some(n),
            Some(Amount::Percent(n)) => cap.memory_percent = Some(n),
            None => {}
        }
        cap
    }

    fn exceeds(self, ceiling: Self) -> bool {
        self.threads
            .zip(ceiling.threads)
            .is_some_and(|(need, max)| need > max)
            || self
                .memory
                .zip(ceiling.memory)
                .is_some_and(|(need, max)| need > max)
    }
}

impl Budget {
    /// Whether the project's share is larger than this budget, or the checkout's share larger than
    /// the project's, so admission reduces it.
    pub fn clamps(&self, project: Cap, checkout: Cap) -> bool {
        let machine = Cap {
            threads: Some(self.threads),
            memory: Some(self.memory),
            ..Cap::default()
        };
        let project = project.resolved(self);
        let checkout = checkout.resolved(self);
        project.exceeds(machine) || checkout.exceeds(machine.strictest(project))
    }

    /// The most memory a run under both caps may ask for. No limit, or a limit of zero, is no
    /// ceiling.
    pub fn memory_ceiling(&self, cap: Cap, checkout: Cap) -> u64 {
        let limit = cap.strictest(checkout).resolved(self);
        limit.memory.filter(|room| *room != 0).unwrap_or(u64::MAX)
    }
}

#[cfg(target_os = "linux")]
impl crate::Queue {
    /// Private fixtures can give their small workload a cold estimate of their own: on a fixed
    /// machine, `setting` names an environment variable that holds the estimate in MiB, at least
    /// 256. Anywhere else, and for any other value, the estimate is `default`.
    pub fn fixture_memory(&self, setting: &str, default: u64) -> u64 {
        if !matches!(self.probe, crate::Probe::Fixed(_)) {
            return default;
        }
        std::env::var(setting)
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .and_then(|mib| mib.checked_mul(1 << 20))
            .filter(|bytes| *bytes >= 256 << 20)
            .unwrap_or(default)
    }
}

impl Store {
    /// Reads the measured runs of the workload `key` in `request`'s project and class and, once
    /// there is one, sizes `request` from their estimate. The caller records the run's pass in the
    /// history it gets back.
    pub fn workload_for(
        &self,
        request: &mut Request,
        key: &str,
    ) -> fastgate_diag::Result<WorkloadHistory> {
        let history = self.workload_history(&request.project, key, request.class)?;
        if let Some(estimate) = history.estimate() {
            estimate.apply(request, 0);
        }
        Ok(history)
    }
}

#[cfg(test)]
mod tests;
