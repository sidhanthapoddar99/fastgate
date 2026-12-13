//! Deterministic admission order for one snapshot of the queue.

use super::Waiter;
use crate::model::Ticket;

pub(super) fn order(waiters: &[Waiter], boot_ms: u64) -> Vec<usize> {
    let mut indexes: Vec<_> = (0..waiters.len()).collect();
    indexes.sort_by_key(|&index| {
        let ticket = &waiters[index].ticket;
        let old = starved(ticket, boot_ms);
        let (sequence, run) = ticket.arrival();
        (
            !super::nested_claim(ticket),
            !old,
            if old { sequence } else { 0 },
            ticket.who.class,
            sequence,
            run,
        )
    });
    indexes
}

/// Whether a ticket has waited past its own starvation bound at `boot_ms`.
pub(super) fn starved(ticket: &Ticket, boot_ms: u64) -> bool {
    boot_ms.saturating_sub(ticket.registered_tick) >= ticket.policy.starve_after_ms
}
