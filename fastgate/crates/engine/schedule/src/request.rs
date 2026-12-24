//! A run's request as data: who asks, what it asks for and whether it waits, and the checks an
//! ask must pass before it reaches the queue.

use crate::model::{Ask, Cap, Class, Limits, Machine};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Whether a run that does not fit now waits for its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Wait for the job's turn until its absolute deadline.
    Until(Instant),
    /// Exit 3 with the run's place, for an agent that would rather do other work first.
    No,
}

impl Wait {
    /// How often a waiting run checks the queue again.
    pub const POLL: Duration = Duration::from_millis(100);

    pub fn deadline(self) -> Option<Instant> {
        match self {
            Self::Until(at) => Some(at),
            Self::No => None,
        }
    }

    pub fn poll(self) -> Option<Duration> {
        match self {
            Self::No => None,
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
    pub ask: Ask,
    pub cap: Cap,
    /// A duration learned from this workload's completed runs.
    pub expected_ms: Option<u64>,
    /// How fast its busiest recent run went, to choose a width beside other suites.
    pub pace: Option<crate::model::Pace>,
    /// Where its first Cargo build goes, when it can do nothing else before that build.
    pub builds: Option<crate::model::Builds>,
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
    } else if !ask.shared_memory.is_empty()
        && (ask.external_minimum() >= ask.memory
            || ask
                .shared_memory
                .iter()
                .any(|(name, bytes)| name.is_empty() || *bytes == 0))
    {
        Some("shared services need named positive allowances and room for the runner".into())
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
