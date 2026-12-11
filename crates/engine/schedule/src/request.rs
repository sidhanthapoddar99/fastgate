//! A run's request as data: who asks, what it asks for and whether it waits, and the checks an
//! ask must pass before it reaches the queue.

use crate::model::{Ask, Cap, Class, Limits, Machine, Priority};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Whether a run that does not fit now waits for its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Wait, checking again every `poll`.
    Yes { poll: Duration },
    /// Wait for the job's turn until its absolute deadline.
    Until(Instant),
    /// Exit 3 with the run's place, for an agent that would rather do other work first.
    No,
}

impl Wait {
    /// How often a waiting run checks the queue again.
    pub const POLL: Duration = Duration::from_millis(100);

    pub fn yes() -> Self {
        Self::Yes { poll: Self::POLL }
    }

    pub fn deadline(self) -> Option<Instant> {
        match self {
            Self::Until(at) => Some(at),
            Self::No | Self::Yes { .. } => None,
        }
    }

    pub fn poll(self) -> Option<Duration> {
        match self {
            Self::No => None,
            Self::Yes { poll } => Some(poll),
            Self::Until(at) => Some(at.saturating_duration_since(Instant::now()).min(Self::POLL)),
        }
    }
}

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

impl Request {
    pub fn stable_budget(
        &self,
        limits: &Limits,
        machine: &Machine,
    ) -> fastgate_diag::Result<(u32, u64)> {
        let budget = limits.budget(machine)?;
        Ok(crate::schedule::most(
            &budget,
            machine,
            self.class,
            self.cap.strictest(self.checkout_cap),
        ))
    }
}

/// Checks an ask before it reaches the queue: a library caller gets the same checks as the command
/// line.
pub fn check_ask(ask: &Ask) -> fastgate_diag::Result<()> {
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
