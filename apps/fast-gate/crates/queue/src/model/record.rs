//! What a ticket and a lease file hold: format 1 of the queue's on-disk records.
//!
//! The compatibility rule: a record only ever gains fields. A reader ignores fields it does not
//! know, and a field never changes its meaning, so every fast-gate that reads format 1 reads a
//! record any later one writes. A change that cannot be made by adding goes in a new folder
//! beside `v1/`, never into these files.

use crate::model::RunId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The format every record in `queue/v1/` is written in.
pub const FORMAT: u32 = 1;

/// What kind of run asks: the edit loop goes ahead of a suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Class {
    /// One test or a name filter: an agent waits on it while it edits.
    Edit,
    /// A whole target, a suite or a gate.
    Suite,
}

/// A landing gate may be given a higher priority than everything else that waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Priority {
    Landing,
    Normal,
}

/// How a run holds a named lock: many readers, or one writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LockMode {
    Shared,
    Exclusive,
}

/// A claim on a counted resource, such as database connections: how many this run takes, and how
/// many there are, which the resource's owner knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub count: u32,
    pub capacity: u32,
}

/// What a run asks for. Threads are a range, because a runner fixes its width when it starts:
/// it gets as many as fit, up to `threads_max`, and waits until at least `threads_min` fit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub threads_min: u32,
    pub threads_max: u32,
    /// Bytes: the run's whole process tree at its peak.
    pub memory: u64,
    #[serde(default)]
    pub slots: BTreeMap<String, Slot>,
    #[serde(default)]
    pub locks: BTreeMap<String, LockMode>,
}

/// The most a project's runs may hold at once, resolved against the machine when the run asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cap {
    pub threads: Option<u32>,
    pub memory: Option<u64>,
}

/// Who asks: shown by `fast-gate queue`, and used to take turns between projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    pub project: String,
    pub worktree: PathBuf,
    /// What the run checks, such as a target name, for a person to read.
    pub target: String,
    pub class: Class,
    pub priority: Priority,
    /// The process that asked, and its start time in clock ticks since boot, so a reused process
    /// ID is never mistaken for it.
    pub pid: u32,
    pub pid_start: u64,
}

/// A waiting run's ticket, `tickets/<run>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub format: u32,
    pub run: RunId,
    pub who: Who,
    pub ask: Ask,
    #[serde(default)]
    pub cap: Cap,
    /// The memory the asking process's own cgroup leaves room for, when a limit binds it.
    #[serde(default)]
    pub cgroup_room: Option<u64>,
    pub asked_at_ms: u64,
}

/// What a run was granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub threads: u32,
    pub memory: u64,
    pub at_ms: u64,
}

/// A running run's lease, `leases/<run>.json`: its ticket, what it was granted, and the cgroup that
/// measures it once the holder names one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub grant: Grant,
    #[serde(default)]
    pub cgroup: Option<PathBuf>,
}

impl Lease {
    pub fn run(&self) -> &RunId {
        &self.ticket.run
    }
}
