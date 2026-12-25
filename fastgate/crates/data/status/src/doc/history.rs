//! The store's history: finished runs with their results, and the times of targets and cases.

use serde::{Deserialize, Serialize};

/// The newest finished runs on the machine, every project, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct History {
    pub runs: Vec<RunResult>,
    /// When the store was read.
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunResult {
    pub id: String,
    pub project: String,
    pub worktree: String,
    pub started_ms: i64,
    pub commit: Option<String>,
    /// The name filter, when the run kept only some cases.
    pub filter: Option<String>,
    #[serde(rename = "fast_gate")]
    pub fastgate: String,
    pub targets: Vec<TargetResult>,
    /// The failed attempts, in the order the store keeps them.
    pub failures: Vec<CaseFailure>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetResult {
    pub target: String,
    /// `passed`, `failed`, `not_run` or `no_tests`.
    pub status: String,
    /// False when fail fast cut its selection short.
    pub complete: bool,
    pub wall_ms: u64,
    pub peak_bytes: Option<u64>,
    /// The target's log file.
    pub log: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseFailure {
    pub target: String,
    pub case_id: String,
    pub attempt: u32,
    pub duration_ms: Option<u64>,
}

/// The times of targets and cases, from the runs the store keeps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Timings {
    /// Every target with a full run, slowest newest time first. `None` in a live view, because no
    /// page shows them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<TargetTimes>>,
    /// The case lists, read on a clock of their own: one read walks every case row the store
    /// keeps, so a live view reads them only while they are shown.
    pub cases: super::Part<super::Shared<CaseLists>>,
    pub read_at_ms: u64,
}

/// The slowest cases and the ones getting slower, across every project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseLists {
    /// The slowest cases of the machine and the slowest few of each target, in one list, by
    /// their newest time.
    pub slowest: Vec<CaseTimes>,
    /// The cases whose newest time grew most against their median.
    pub slowing: Vec<CaseTimes>,
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetTimes {
    pub project: String,
    pub target: String,
    pub runs: u32,
    pub last_ms: u64,
    pub previous_ms: Option<u64>,
    pub p50_ms: u64,
    pub p95_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseTimes {
    pub project: String,
    pub target: String,
    pub case_id: String,
    pub runs: u32,
    pub last_ms: u64,
    pub previous_ms: Option<u64>,
    pub p50_ms: u64,
    pub p95_ms: u64,
    pub last_status: String,
}
