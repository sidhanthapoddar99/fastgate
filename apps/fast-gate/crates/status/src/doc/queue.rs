//! The queue as a view shows it: what runs, what waits and why, and the budget they share.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueView {
    /// `systemd` or `process-group`: how a new run would be contained.
    pub containment: String,
    pub budget: Budget,
    pub running: Vec<Running>,
    pub waiting: Vec<Waiting>,
    pub held_projects: Vec<String>,
    pub held_runs: Vec<String>,
    /// Live entries that cannot be read.
    pub damaged: Vec<Damaged>,
    /// Why running runs cannot start new work under the current memory reading.
    pub memory_start_block: Option<String>,
}

/// fast-gate's budget on this machine and what it keeps free.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    pub threads: u32,
    pub memory: u64,
    pub reserve_threads: u32,
    pub reserve_memory: u64,
    /// No run starts while available memory is below this.
    pub floor: u64,
    pub lane_threads: u32,
    pub lane_memory: u64,
}

/// A run that holds a lease.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Running {
    pub run: String,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    /// `edit` or `suite`.
    pub class: String,
    /// `landing` or `normal`.
    pub priority: String,
    pub threads: u32,
    pub memory: u64,
    /// What its slice uses now, when it has one that could be read.
    pub memory_now: Option<u64>,
    pub cpu_threads: Option<f64>,
    pub running_ms: u64,
    /// The target's median time from the store, when it has one.
    pub usual_ms: Option<u64>,
    pub pid: u32,
    /// False once the process that took the lease has exited.
    pub holder_alive: bool,
    /// Anything that stops it starting new work or that cannot be verified.
    pub note: Option<String>,
}

/// A run that waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    pub run: String,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    pub class: String,
    pub priority: String,
    pub threads_min: u32,
    pub threads_max: u32,
    pub memory: u64,
    pub waited_ms: u64,
    /// From 1 among the runs not held; 0 for a held run or one that starts at its next check.
    pub place: usize,
    /// What it waits for, such as `threads`, `memory`, `floor`, `share-threads`, `slot`, `lock`
    /// or `held`; `None` when it starts at its next check.
    pub kind: Option<String>,
    /// Why it waits, in one line.
    pub why: String,
    /// How long until it may start, when the times of what runs are known.
    pub estimate_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Damaged {
    pub run: String,
    pub lease: bool,
    pub why: String,
}
