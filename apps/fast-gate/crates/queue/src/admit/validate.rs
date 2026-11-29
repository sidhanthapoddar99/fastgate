//! Validate admission requests before they enter the planner.
use super::{Machine, Ticket, above_bound};
use crate::model::{self, Ask};
use crate::schedule;
use fast_gate_diag::{Diagnostic, codes::queue as code};

/// Why `t` could never start: wider than its caller may run, past the whole budget, or above a
/// cgroup's limit; `None` when it can.
pub(super) fn never_starts(
    too_wide: Option<String>,
    budget: &model::Budget,
    machine: &Machine,
    t: &Ticket,
) -> fast_gate_diag::Result<Option<String>> {
    match too_wide.or_else(|| schedule::never_fits(budget, machine, t)) {
        Some(why) => Ok(Some(why)),
        None => above_bound(t),
    }
}

/// Checks an ask before it reaches the queue: a library caller gets the same checks as the command
/// line.
pub(super) fn check_ask(ask: &Ask) -> fast_gate_diag::Result<()> {
    let why = if ask.threads_min == 0 {
        Some("it asks for no threads at least; ask for one or more".to_owned())
    } else if ask.threads_max < ask.threads_min {
        Some(format!(
            "it asks for {} to {} threads; the most must not be below the least",
            ask.threads_min, ask.threads_max
        ))
    } else if ask.memory == 0 {
        Some("it asks for no memory".to_owned())
    } else {
        ask.slots
            .iter()
            .find(|(_, slot)| slot.taken(ask.threads_min) > slot.capacity)
            .map(|(name, slot)| {
                format!(
                    "it asks for {} of the slot `{name}` at {} threads, which holds {}: it \
                     could never start",
                    slot.taken(ask.threads_min),
                    ask.threads_min,
                    slot.capacity
                )
            })
    };
    match why {
        Some(why) => Err(Box::new(Diagnostic::error(&code::BAD_ASK, why))),
        None => Ok(()),
    }
}
