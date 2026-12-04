//! Capacity checks that depend on a whole budget before live grants are charged.

use crate::machine::Machine;
use crate::model::{Ask, Budget, Cap, Class, Ticket};

const SHORT_LIMIT_MS: u64 = 30_000;

/// A measured short run belongs in the edit lane only if its whole ask fits there.
pub(crate) fn short_ask(budget: &Budget, ask: &Ask, expected_ms: Option<u64>) -> bool {
    !ask.alone
        && ask.threads_min > 0
        && ask.threads_max <= budget.lane_threads
        && ask.memory > 0
        && ask.memory <= budget.lane_memory
        && expected_ms.is_some_and(|ms| ms <= SHORT_LIMIT_MS)
}

/// The most threads and memory a run of `class` under `cap` could ever be granted here, with
/// nothing else running.
pub fn most(budget: &Budget, machine: &Machine, class: Class, cap: Cap) -> (u32, u64) {
    let (mut threads, mut memory) = (budget.threads, budget.memory);
    if class != Class::Edit {
        threads = threads.saturating_sub(budget.lane_threads);
        memory = memory.saturating_sub(budget.lane_memory);
    }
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
            crate::bytes(ask.memory),
            crate::bytes(memory)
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
