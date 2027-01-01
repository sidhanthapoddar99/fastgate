//! Sizing with no config in sight: the plain resource ask, and what a run may add to it.

use super::Ask;

/// The most a run that asked for `asked` may get of `free` bytes: above its ask at most half of them. A
/// run keeps its grant until it ends, also when it has lent its threads, so a run that took all
/// would leave the ones that borrow them nothing to start with.
pub(crate) fn most_of(asked: u64, free: u64) -> u64 {
    asked.saturating_add(free / 2).min(free)
}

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
            services: Default::default(),
            service_bytes: 0,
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

    /// Never spend the same memory on the runner and on its services. Keep a proven
    /// width if it still fits, even when there is no space for the usual margin.
    pub(crate) fn runner_width(&self, offered: u32, runner: u64) -> u32 {
        let Some(growth) = self.grow.filter(|_| self.service_bytes > 0) else {
            return offered;
        };
        let each = growth.runner_cost();
        let Some(fits) = runner.checked_div(each) else {
            return offered;
        };
        let proven = growth
            .proven
            .filter(|(_, used)| *used <= runner)
            .map_or(0, |(threads, _)| threads);
        offered.min(
            u32::try_from(fits)
                .unwrap_or(u32::MAX)
                .max(proven)
                .max(self.threads_min)
                .max(1),
        )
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

    /// Lets the granted run grow to the threads that it would have started on, `threads` at most: a
    /// thread may have as little memory as it has at a start on all of them. As in
    /// [`Self::borrow_by_measure`] the plan's own number changes, and `each` keeps the plan.
    pub fn grow_as_started(&mut self, threads: u32) {
        let widest = u64::from(threads.min(self.threads_max).max(1));
        if let Some(growth) = &mut self.grow {
            let least = most_of(self.memory, growth.most) / widest;
            growth.each = growth.per_thread;
            growth.per_thread = growth.per_thread.min(least.max(1));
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
        if let Some(growth) = &mut self.grow {
            growth.live = (memory < growth.most).then_some(growth.most);
            growth.most = match growth.live {
                Some(_) => memory,
                None => growth.most.min(ANY_WIDTH),
            };
        }
        self
    }
}

impl super::Growth {
    pub(crate) fn runner_cost(self) -> u64 {
        if self.start_cost > 0 {
            self.start_cost
        } else if self.measured > 0 {
            self.measured
        } else {
            self.each.max(self.per_thread)
        }
    }
}

impl super::Lease {
    /// An existing hard limit cannot be raised by lending CPU. A run borrows threads only as far
    /// as its memory reaches, until it has the most it can get or enough for any width.
    pub fn width_limit(&self, runner_memory: u64) -> u32 {
        let ticket = &self.ticket;
        let ask = &ticket.ask;
        let current = self.grant.threads;
        if self.fixed_width() {
            return current;
        }
        if ask.service_bytes > 0 {
            return current.max(ask.runner_width(ask.threads_max, runner_memory));
        }
        let mut limit = ask.threads_max;
        // A live run's runner memory is checked against `growth.live`, with service memory apart.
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

impl Ask {
    /// Only after admission. Older readers check expanded threads against the granted
    /// plan's measured rate, so encode the widest possible expansion there. Keep
    /// the price used for admission for every decision without a fresh sample.
    pub fn allow_samples(&mut self, memory: u64) {
        if self.service_bytes == 0 || self.no_loan {
            return;
        }
        let Some(plan) = &mut self.grow else { return };
        let runner = memory.saturating_sub(self.service_bytes);
        let rate = runner / u64::from(self.threads_max.max(1));
        if rate > 0 && rate < plan.runner_cost() {
            plan.start_cost = plan.runner_cost();
            plan.measured = rate;
        }
    }
}

impl super::Lease {
    /// Whether the run keeps the width it started on until it ends.
    pub(crate) fn fixed_width(&self) -> bool {
        let ticket = &self.ticket;
        ticket.parent.is_some()
            || ticket.explicit_share()
            || !ticket.ask.slots.is_empty()
            || ticket.ask.alone
    }

    /// The upper bound on a published width, including growth the run's own
    /// memory table funded. Without a sample use width_limit instead.
    pub fn recorded_limit(&self, runner: u64) -> u32 {
        let ask = &self.ticket.ask;
        let limit = self.width_limit(runner);
        let Some(plan) = ask.grow.filter(|g| g.start_cost > 0) else {
            return limit;
        };
        if self.fixed_width() {
            return limit;
        }
        let fits = runner / plan.measured.max(1);
        limit.max(u32::try_from(fits).unwrap_or(u32::MAX).min(ask.threads_max))
    }
}
