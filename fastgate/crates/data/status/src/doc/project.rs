//! Per project: analytics from the store, build disk, and the config for the folder in view.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What the projects ran and hold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Analytics {
    /// Each project the store or the queue knows. `None` in a live view, because no page shows
    /// these numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<ProjectStats>>,
    /// The build folders of every worktree the views know. It is walked rarely, because a build
    /// folder can hold a million files.
    pub builds: super::Part<super::Shared<Builds>>,
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectStats {
    pub project: String,
    /// Finished runs the store keeps.
    pub runs: u32,
    /// Runs whose every target passed.
    pub passed: u32,
    /// Runs with a failed target.
    pub failed: u32,
    /// The sum of each run's target times, oldest run first, for a trend line.
    pub run_ms: Vec<u64>,
    /// The median of `run_ms`.
    pub median_run_ms: Option<u64>,
    /// Its runs' CPU and memory now, from the share.
    pub cpu_threads: Option<f64>,
    pub memory: Option<u64>,
    /// From the share, as its row says them: how many of its live runs hold a grant of their own,
    /// and the other projects whose runs hold the rest and measure their use.
    pub charged_runs: u32,
    pub counted_in: Vec<String>,
}

/// The projects whose every checkout, and the repository it belongs to, lies in a folder for
/// temporary files, such as those that trials and tests make.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemporaryProjects {
    /// Their IDs, in order.
    pub projects: Vec<String>,
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Builds {
    /// Project data inside fastgate's home, separate from checkout folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<super::Part<Storage>>,
    pub worktrees: Vec<WorktreeBuild>,
    /// The sum over the worktrees that were measured: the whole only while `unknown` is empty.
    pub bytes: u64,
    /// Folders that could not be measured, one line each.
    pub unknown: Vec<String>,
    pub measured_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorktreeBuild {
    /// The project whose run named this worktree, when one did.
    pub project: Option<String>,
    pub worktree: PathBuf,
    /// `None` when one of its build folders could not be measured.
    pub bytes: Option<u64>,
}

/// The config in force for the folder in view, masked as `config show` masks it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigView {
    pub root: PathBuf,
    pub file: PathBuf,
    pub rows: Vec<ConfigRow>,
    pub warnings: Vec<String>,
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigRow {
    pub key: String,
    /// The value as JSON text, with secrets masked.
    pub value: String,
    /// Where it came from, such as `.fastgate/fastgate.yaml:4:1` or `built-in default`.
    pub source: String,
    /// How many lower layers it overrides.
    pub overrides: u32,
}

/// Project storage, excluding the shared database. An unknown size stays unknown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Storage {
    /// Space level when the projects were measured.
    pub level: Option<super::SpaceLevel>,
    pub total_bytes: Option<u64>,
    /// Largest measured project first, then projects whose total is unknown.
    pub projects: Vec<StoredProject>,
    pub last_cleanup_ms: Option<u64>,
    pub retention: Option<Retention>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Retention {
    pub history_days: u32,
    pub cache_days: u32,
    pub old_builds_after_days: u32,
    pub old_builds_keep: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredProject {
    pub project: String,
    pub runs: u64,
    pub bytes: Option<u64>,
    pub builds: Option<u64>,
    pub passes: Option<u64>,
    pub logs: Option<u64>,
    pub graph: Option<u64>,
    pub removed: Option<u64>,
    /// The next automatic cleanup's estimate, independent of the manual preview.
    pub next_bytes: Option<u64>,
    /// One read-only command, never an instruction to confirm removal.
    pub command: Option<String>,
}
