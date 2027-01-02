//! The queue as a view shows it: what runs, what waits and why, and the budget they share.

use fastgate_base::allowance::{MemoryUse, ThreadUse};
use fastgate_base::progress::{Step, Target};
use fastgate_base::starter::Starter;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueView {
    /// When it was read, and how often a live view reads it now.
    #[serde(flatten)]
    pub clock: Clock,
    /// `systemd` or `process-group`: how a new run would be contained.
    pub containment: String,
    pub budget: Budget,
    /// The threads and the memory of all runs together. `None` in the document of an older
    /// fastgate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_use: Option<ThreadUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_use: Option<MemoryUse>,
    pub running: Vec<Running>,
    pub waiting: Vec<Waiting>,
    /// Live entries that cannot be read.
    pub damaged: Vec<Damaged>,
    /// Why running runs cannot start new work under the current memory reading.
    pub memory_start_block: Option<String>,
}

impl QueueView {
    /// The runs that hold a lease: the running rows that are not claims, because a claim, such as
    /// on a run's outputs, is part of a run, not a run of its own.
    pub fn runs(&self) -> usize {
        self.running.iter().filter(|r| !r.claim).count()
    }
}

/// When the queue was read, and how often a live view reads it now: every second, or less often
/// while it holds many entries, because each entry costs a little at every read. A view shows the
/// age while the clock is slower than its own, so a queue read earlier never looks current.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clock {
    pub read_at_ms: u64,
    pub every_ms: u64,
}

/// fastgate's budget on this machine and what it keeps free.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    pub threads: u32,
    pub memory: u64,
    pub reserve_threads: u32,
    pub reserve_memory: u64,
    /// No run starts while available memory is below this.
    pub floor: u64,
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
    /// The priority class of this run.
    pub priority: String,
    /// Who started the command it belongs to.
    #[serde(default)]
    pub started_by: Starter,
    /// The version of fastgate it runs with. `None` for a run of an older one, which does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastgate: Option<String>,
    /// The filter of a run that was given `--filter` or `--case`. `None` for a full run, and for
    /// one that does not say it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Its share of the machine: how many threads, such as tests, it may start at once.
    pub threads: u32,
    /// The most it asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_max: Option<u32>,
    /// The starting width and the numbers behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<fastgate_schedule::model::Start>,
    /// The original grant, absent when the run did not say why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_reason: Option<String>,
    pub memory: u64,
    /// What its slice uses now, when it has one that could be read.
    pub memory_now: Option<u64>,
    pub cpu_threads: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "fastgate_base::allowance::ThreadSharing::is_empty"
    )]
    pub thread_sharing: fastgate_base::allowance::ThreadSharing,
    /// How many threads it may use and does use, and why not more. `None` in the document of an
    /// older fastgate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_use: Option<ThreadUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_use: Option<MemoryUse>,
    /// What it was allowed and used before, oldest first: each change since its start, and from
    /// the first look of a live view on, every look of the last ten minutes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub past: Vec<Moment>,
    pub running_ms: u64,
    /// The median time of its target's full runs, or of those with the same filter, when it is
    /// known.
    pub usual_ms: Option<u64>,
    pub pid: u32,
    /// False once the process that took the lease has exited.
    pub holder_alive: bool,
    /// Whether its grant counts against fastgate's budget, as admission counts it: false for a
    /// run inside a live parent's grant, which the held totals leave out.
    pub charged: bool,
    /// The project of the live run whose grant holds it, exactly when it is not charged. Its use
    /// is measured inside that run's slice.
    pub parent_project: Option<String>,
    /// A claim, such as on a run's outputs: no threads, memory or slice of its own, because the
    /// run it is part of counts its use. It is listed, but it is not a run.
    pub claim: bool,
    /// What each of its targets does now. `None` for a run that does not say: one of an earlier
    /// fastgate, or one on a machine with no RAM folder for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<Target>>,
    /// The scripts that its targets need, each once. None for a run that does not say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// Anything that stops it starting new work or that cannot be verified.
    pub note: Option<String>,
}

/// What a run was allowed at one moment, and what it used then.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Moment {
    pub at_ms: u64,
    /// The threads that it was allowed.
    pub allowed: u32,
    /// The threads that worked. `None` when nobody looked, or nobody could measure them.
    pub busy: Option<f64>,
    pub memory_allowed: u64,
    pub memory_in_use: Option<u64>,
}

/// A run that waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_detail: Option<fastgate_schedule::schedule::MemoryWait>,
    pub run: String,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    pub class: String,
    pub priority: String,
    #[serde(default)]
    pub started_by: Starter,
    /// The version of fastgate it runs with. `None` for a run of an older one, which does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastgate: Option<String>,
    pub threads_min: u32,
    pub threads_max: u32,
    pub memory: u64,
    #[serde(default, skip_serializing_if = "crate::wait::is_zero")]
    pub service_bytes: u64,
    pub waited_ms: u64,
    /// From 1 among the runs not held; 0 for a held run or one that starts at its next check.
    pub place: usize,
    /// What it waits for, such as `threads`, `memory`, `floor`, `share-threads`, `slot` or `held`;
    /// `None` when it starts at its next check.
    pub kind: Option<String>,
    /// Why it waits, in one line.
    pub why: String,
    /// Expected duration of this workload once started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ahead: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holding: Vec<String>,
    /// How long until it may start, when the times of what runs are known.
    pub estimate_ms: Option<u64>,
}

impl Waiting {
    /// Queue order and live grants relevant to this reason.
    pub fn queue_context(&self) -> String {
        let mut parts = Vec::new();
        if !self.ahead.is_empty() {
            parts.push(format!("ahead in plan {}", self.ahead.join(", ")));
        }
        if !self.holding.is_empty() {
            parts.push(format!("related grants {}", self.holding.join(", ")));
        }
        parts.join(" · ")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Damaged {
    pub run: String,
    pub lease: bool,
    pub why: String,
}
