//! The time of every run, target and test case, kept in the home's store, so budgets, slowest-first
//! order, `plan` and `times` read one history.
//!
//! A run writes its rows in one batch with [`record`], which also prunes each target to its last
//! [`KEEP_RUNS`] runs. Readers ask for one target's history with [`target_stats`] and for its cases
//! with [`case_stats`]; a store that holds no timings yet gives an empty history, never an error.

/// The order is part of the stored format. Unknown statuses are written out in full.
pub const PACKED_CASE_STATUSES: [&str; 4] = [
    crate::outcome::PASSED,
    crate::outcome::FAILED,
    crate::outcome::NOT_RUN,
    "unjudged",
];

mod cases;
mod count;
pub mod insights;
mod native;
mod read;
#[cfg(test)]
pub(crate) use read::tests as fixtures;
mod recent;
mod stats;
mod test_times;
mod worktree;
mod write;

pub(crate) use cases::pack_older_rows;
pub use count::{last_case_count, last_narrowed_count, longest_case};
pub use native::{native_p95, record_native};
pub(crate) use read::read_error;
pub use read::{
    Dispatch, all_case_stats, case_history, case_stats, dispatch_stats, narrowed_stats,
    open_reader, open_reader_at, open_reader_within, snapshot_at, target_stats,
};
pub use recent::{
    Failure, KnownFailures, RecentRun, RecentTarget, all_target_stats, recent_runs_known,
};
pub use stats::{Stats, percentile};
pub use test_times::{Setup, SetupPart, TestTimes};
pub use worktree::{WorktreeResult, worktree_results};
pub use write::{KEEP_RUNS, no_start_time, record};
pub(crate) use write::{clamp, insert_rows, nanos};

use serde::Serialize;
use std::time::Duration;

/// One run of `fastgate run`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRow {
    /// Unique per run, such as `20261129T083000-4f2a`.
    pub id: String,
    /// The project ID the run belongs to.
    pub project: String,
    /// When the run started, in milliseconds since the Unix epoch.
    pub started_ms: i64,
    /// The commit checked out, when git could say.
    pub commit: Option<String>,
    /// The worktree's root folder.
    pub worktree: String,
    /// How many test processes ran at once.
    pub width: u32,
    /// The highest load average the run saw, per CPU.
    pub load_max: Option<f64>,
    /// Whether the machine was over-full at some point in the run.
    pub over_full: bool,
    /// fastgate's version.
    pub fastgate: String,
    /// The `--filter` text, when the run kept only some of its targets' cases. Its target times
    /// then stand for part of a target, so they never count as the target's time, and it never
    /// pushes a whole run out of a target's history.
    pub filter: Option<String>,
}

/// One target in a run.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TargetRow {
    pub target: String,
    /// `passed`, `failed`, `not_run` or `no_tests`.
    pub status: String,
    pub completion: Completion,
    /// The target's wall time, from prepare to the end of its run.
    pub wall: Duration,
    /// What it waited for others inside that time.
    #[serde(default)]
    pub waits: crate::commands::Waits,
    /// Where the time of its tests went.
    #[serde(default)]
    pub tests: TestTimes,
    /// The runner's tool and version, such as `fastgate rust`.
    pub tool: Option<String>,
    /// The peak memory of the target's process tree, in bytes, when a cgroup measured it.
    pub peak_bytes: Option<u64>,
    /// What the peak covers, such as `cgroup scope` or `none`.
    pub peak_scope: Option<String>,
    /// The target's log file.
    pub log: Option<String>,
}

/// Whether fail fast cut this target's selection short.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Completion {
    Complete,
    Stopped,
}

/// One attempt of one test case.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CaseRow {
    pub target: String,
    pub case_key: String,
    pub case_id: String,
    /// The row stands for a whole command with no report, so it never shares a key with a
    /// reported case of the same name.
    pub whole: bool,
    /// 1 for the first attempt.
    pub attempt: u32,
    /// `passed`, `failed`, `not_run` or `unjudged`.
    pub status: String,
    /// The case's own time, when it ran.
    pub duration: Option<Duration>,
    /// The case's CPU time, when the runner reports it.
    pub cpu: Option<Duration>,
    /// The case's peak memory, when the runner reports it.
    pub peak_bytes: Option<u64>,
}

/// One case's history, newest run first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CaseStats {
    pub target: String,
    #[serde(skip)]
    pub case_key: Option<String>,
    pub case_id: String,
    /// The case is a whole command with no report.
    pub whole: bool,
    #[serde(flatten)]
    pub stats: Stats,
    /// The status of the newest attempt.
    pub last_status: String,
}

/// Keyed history for dispatch. A case can have a verdict before it has a passing time.
pub struct CaseHistory {
    pub case_key: String,
    pub case_id: String,
    pub last_failed: bool,
    pub passing: Option<Stats>,
}
