use crate::machine::{self, Machine};
use crate::model::{Ask, Budget, Cap, Class, FORMAT, Limits, Priority, Ticket, WaitingPolicy, Who};
use fastgate_base::RunId;
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Opt in to fixed capacity for a private test queue.
pub const FIXED_QUEUE_CAPACITY_ENV: &str = "FG_TEST_FIXED_QUEUE_CAPACITY";

/// Where the queue reads the machine's state.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    /// Read the host at each check.
    Live,
    /// Fixed capacity for a test that must not depend on live machine load.
    Fixed(Machine),
}

impl Probe {
    pub(crate) fn read(&self) -> fastgate_diag::Result<Machine> {
        match self {
            Self::Live => machine::probe(),
            Self::Fixed(machine) => Ok(machine.clone()),
        }
    }

    pub(crate) fn own_threads(&self, machine: &Machine) -> fastgate_diag::Result<u32> {
        match self {
            Self::Live => machine::own_threads(),
            Self::Fixed(_) => Ok(machine.threads),
        }
    }
}

impl crate::Queue {
    /// The machine's state now.
    pub fn machine(&self) -> fastgate_diag::Result<Machine> {
        self.probe.read()
    }
}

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

    pub(crate) fn deadline(self) -> Option<Instant> {
        match self {
            Self::Until(at) => Some(at),
            Self::No | Self::Yes { .. } => None,
        }
    }

    pub(crate) fn poll(self) -> Option<Duration> {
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
    #[cfg(test)]
    pub(crate) fn fixture(
        run: RunId,
        worktree: &std::path::Path,
        project: &str,
        target: &str,
        threads: u32,
        memory: u64,
    ) -> Self {
        Self {
            run,
            worktree: worktree.to_owned(),
            project: project.into(),
            target: target.into(),
            class: Class::Suite,
            priority: Priority::Normal,
            ask: Ask {
                threads_min: threads,
                threads_max: threads,
                memory,
                temp: None,
                slots: Default::default(),
                locks: Default::default(),
                alone: false,
            },
            cap: Cap::default(),
            checkout_cap: Cap::default(),
            expected_ms: None,
            memory_estimate: None,
        }
    }

    pub(crate) fn into_ticket(
        self,
        (pid, pid_start): (u32, u64),
        boot_id: Option<String>,
        disk: Option<crate::disk::Policy>,
        budget: &Budget,
    ) -> Ticket {
        Ticket {
            format: FORMAT,
            run: self.run,
            who: Who {
                project: self.project,
                worktree: self.worktree,
                target: self.target,
                class: self.class,
                priority: self.priority,
                pid,
                pid_start,
                boot_id,
            },
            ask: self.ask,
            cap: self.cap,
            checkout_cap: self.checkout_cap,
            bounds: Vec::new(),
            disk,
            asked_at_ms: now_ms(),
            seq: 0,
            ledger_root: None,
            registered_tick: None,
            deadline_tick: None,
            expected_ms: self.expected_ms,
            memory_estimate: self.memory_estimate,
            policy: Some(WaitingPolicy {
                kept: budget.kept(),
                starve_after_ms: budget.starve_after_ms,
            }),
            parent: None,
            needs: Vec::new(),
        }
    }

    pub(crate) fn stable_budget(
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
