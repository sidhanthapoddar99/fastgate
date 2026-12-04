//! Deterministic admission order for one snapshot of the queue.

use super::Waiter;
use crate::model::{Budget, Ticket};

pub(super) fn order(waiters: &[Waiter], now_ms: u64, budget: &Budget) -> Vec<usize> {
    let mut indexes: Vec<_> = (0..waiters.len()).collect();
    indexes.sort_by_key(|&index| {
        let ticket = &waiters[index].ticket;
        let age_limit = ticket
            .policy
            .map_or(budget.starve_after_ms, |p| p.starve_after_ms);
        let old = starved(ticket, now_ms, age_limit);
        let (sequence, time, run) = ticket.arrival();
        (
            !super::nested_claim(ticket),
            !old,
            if old { (sequence, time) } else { (0, 0) },
            ticket.who.class,
            sequence,
            time,
            run,
        )
    });
    indexes
}

/// Whether a ticket has waited past the starvation bound.
pub fn starved(ticket: &Ticket, now_ms: u64, starve_after_ms: u64) -> bool {
    let age = ticket.registered_tick.map_or_else(
        || now_ms.saturating_sub(ticket.asked_at_ms),
        |tick| crate::model::boot_ms().saturating_sub(tick),
    );
    age >= starve_after_ms
}
