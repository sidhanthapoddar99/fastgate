//! Admission forecasts leave the enforced cap intact. The queue reserves the largest
//! possible growth of one job on top of the sum of the current debits.

use super::Live;
use crate::model::Ticket;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Memory {
    pub debit: u64,
    pub growth: u64,
}

impl Memory {
    pub fn waiting(ticket: &Ticket) -> Self {
        let debit = ticket.ask.admission_memory();
        Self {
            debit,
            growth: ticket.ask.memory - debit,
        }
    }

    pub fn running(live: &Live) -> Self {
        let hard = live.lease.grant.memory;
        let debit = live.memory_now.map_or(hard, |current| {
            // Charge the cap until the queue can read the verified cgroup.
            live.lease
                .ticket
                .ask
                .admission_memory()
                .min(hard)
                .max(current)
        });
        Self {
            debit,
            growth: hard.saturating_sub(debit),
        }
    }

    pub fn add(self, next: Self) -> Self {
        Self {
            debit: self.debit.saturating_add(next.debit),
            growth: self.growth.max(next.growth),
        }
    }

    pub fn reserved(self) -> u64 {
        self.debit.saturating_add(self.growth)
    }
}
