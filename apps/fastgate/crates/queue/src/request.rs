use crate::model::{Ask, Cap, Class, Priority, RunId};
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::PathBuf;

/// One run's request.
#[derive(Debug, Clone)]
pub struct Request {
    pub run: RunId,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    pub class: Class,
    pub priority: Priority,
    pub ask: Ask,
    pub cap: Cap,
    /// A duration learned from this workload's completed runs.
    pub expected_ms: Option<u64>,
    /// Expected live memory demand, separate from the declared hard cap in ask.
    pub memory_estimate: Option<u64>,
    pub checkout_cap: Cap,
}

/// Checks an ask before it reaches the queue: a library caller gets the same checks as the command
/// line.
pub(crate) fn check_ask(ask: &Ask) -> fastgate_diag::Result<()> {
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
