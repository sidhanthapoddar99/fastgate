//! Capacity checks that depend on a whole budget before live grants are charged.

use crate::model::{Budget, Cap, Class, Machine, Ticket};
use fastgate_base::format::bytes;

/// The most threads and memory a run under `cap` could ever be granted here, with
/// nothing else running.
pub fn most(budget: &Budget, machine: &Machine, _class: Class, cap: Cap) -> (u32, u64) {
    let (mut threads, mut memory) = (budget.threads, budget.memory);
    let cap = cap.resolved(budget);
    threads = cap.threads.map_or(threads, |c| c.min(threads));
    memory = cap.memory.map_or(memory, |c| c.min(memory));
    let kept = budget.floor.max(budget.reserve_memory);
    (
        threads,
        memory.min(machine.memory_total.saturating_sub(kept)),
    )
}

/// Why `t` could never start on this machine, whatever else runs, or `None` when it can.
pub fn never_fits(budget: &Budget, machine: &Machine, t: &Ticket) -> Option<String> {
    let ask = &t.ask;
    let (threads, memory) = most(
        budget,
        machine,
        t.who.class,
        t.cap.strictest(t.checkout_cap),
    );
    if ask.threads_min > threads {
        return Some(format!(
            "it needs at least {} threads, and fastgate may hold at most {threads} for it",
            ask.threads_min
        ));
    }
    if ask.memory > memory {
        return Some(format!(
            "it needs {}, and fastgate may hold at most {} for it",
            bytes(ask.memory),
            bytes(memory)
        ));
    }
    let slot = ask
        .slots
        .iter()
        .find(|(_, s)| s.taken(ask.threads_min) > s.capacity);
    slot.map(|(name, s)| {
        let need = s.taken(ask.threads_min);
        format!("it needs {need} of `{name}`, which has {}", s.capacity)
    })
}
