//! Sizing with no config in sight: the plain resource ask, a share's cap from its amounts, and the
//! ceilings a budget sets. The caller turns its config into these inputs.

use super::{Ask, Budget, Cap};
use fastgate_base::amount::Amount;

impl Ask {
    /// Asks for no more than `threads`, and waits for no more either.
    pub fn at_most(&mut self, threads: u32) {
        self.threads_max = self.threads_max.min(threads);
        self.threads_min = self.threads_min.min(self.threads_max);
    }

    /// A resource-only ask, before a caller adds tool-specific claims.
    pub fn resources(threads_max: u32, memory: u64) -> Self {
        Self {
            threads_min: 1,
            threads_max,
            memory,
            slots: Default::default(),
            shared_memory: Default::default(),
            locks: Default::default(),
            alone: false,
            grow: None,
            no_loan: false,
        }
    }

    /// An ask for no share of its own, for a claim beside an enclosing lease.
    pub fn none() -> Self {
        Self {
            threads_min: 0,
            ..Self::resources(0, 0)
        }
    }

    /// Adds `bytes` for what runs beside the runner, to what the run waits for and to what it is
    /// worth giving, each at most `ceiling`.
    pub fn add_memory(&mut self, bytes: u64, ceiling: u64) {
        self.memory = self.memory.saturating_add(bytes).min(ceiling);
        if let Some(growth) = self.grow.as_mut().filter(|growth| growth.wanted > 0) {
            growth.wanted = growth.wanted.saturating_add(bytes).min(ceiling);
        }
    }

    /// Lets the granted run borrow threads on what each one used in earlier runs, where its plan
    /// has more for each. Its memory stays as it was granted. The plan's own number changes,
    /// because every reader of the lease, one of an older version too, checks its width with that.
    /// A run that may not borrow keeps its plan, for the usual growth too.
    pub fn borrow_by_measure(&mut self) {
        if self.no_loan {
            return;
        }
        if let Some(growth) = self.grow.as_mut().filter(|growth| growth.measured > 0) {
            growth.per_thread = growth.per_thread.min(growth.measured);
        }
    }

    /// Funds up to `leaves` leaves side by side, one per thread of `threads`, each with the memory
    /// asked now, plus 256 MiB, and never more than `room`. An ask that may grow still waits only
    /// for what one leaf needs, because the whole of `room` is rarely free at once.
    pub fn fund_leaves(&mut self, leaves: usize, threads: u32, room: u64) {
        let parallel = (leaves as u64).min(u64::from(threads)).max(1);
        let funded = self
            .memory
            .saturating_mul(parallel)
            .saturating_add(256 << 20);
        if let Some(growth) = &mut self.grow {
            let each = funded.div_ceil(u64::from(threads).max(1));
            growth.per_thread = growth.per_thread.max(each);
            self.memory = self.memory.min(room);
        } else {
            self.memory = funded.min(room);
        }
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

#[cfg(test)]
mod tests;

/// With this much memory for its own work a live run may borrow any number of threads. Its cases
/// then wait for memory long before they wait for a thread.
const ANY_WIDTH: u64 = 32 << 30;

impl super::Ask {
    /// The ask as the record of a run that was granted `memory` keeps it. The most it could grow to
    /// has done its work by then, and in a record it only says from which memory on the run may
    /// borrow any width. Programs of every version read that number, so the limit is written there:
    /// a rule that only newer ones know would make the record look damaged to the others. A run
    /// whose memory may grow with its width goes past every limit an older program could check, so
    /// that one reads what the run started with, and the limit itself stands in `live`.
    pub fn granted(mut self, memory: u64) -> Self {
        let own = self.shared_memory.is_empty() && self.external_minimum() == 0;
        if let Some(growth) = &mut self.grow {
            growth.live = (own && memory < growth.most).then_some(growth.most);
            growth.most = match growth.live {
                Some(_) => memory,
                None => growth.most.min(ANY_WIDTH),
            };
        }
        self
    }
}

impl super::Lease {
    /// An existing hard limit cannot be raised by lending CPU. A run borrows threads only as far
    /// as its memory reaches, until it has the most it can get or enough for any width.
    pub fn width_limit(&self, runner_memory: u64) -> u32 {
        let ticket = &self.ticket;
        let ask = &ticket.ask;
        let current = self.grant.threads;
        if ticket.parent.is_some() || ticket.explicit_share() || !ask.slots.is_empty() || ask.alone
        {
            return current;
        }
        let mut limit = ask.threads_max;
        // A runner that shares its grant with services has less than `most`, and never more.
        let most = |growth: super::Growth| match growth.live {
            Some(live) if runner_memory >= growth.most => live.min(ANY_WIDTH),
            _ => growth.most,
        };
        if let Some(growth) = ask.grow
            && runner_memory < most(growth)
            && let Some(funded) = runner_memory.checked_div(growth.per_thread)
        {
            limit = limit.min(u32::try_from(funded).unwrap_or(u32::MAX));
        }
        current.max(limit)
    }
}
