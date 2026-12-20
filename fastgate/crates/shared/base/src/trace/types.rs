//! Wire-safe types for per-run stage spans and repeated-work counters.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Which process recorded a stage span.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessRole {
    Starter,
    Coordinator,
    Worker,
}

/// One timed stage against the run's shared monotonic clock.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageSpan {
    pub name: String,
    pub process: ProcessRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub start_ms: f64,
    pub end_ms: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls: Option<u64>,
}

impl StageSpan {
    pub(crate) fn compare(&self, other: &Self) -> Ordering {
        self.start_ms
            .total_cmp(&other.start_ms)
            .then_with(|| self.end_ms.total_cmp(&other.end_ms))
            .then_with(|| self.name.cmp(&other.name))
            .then_with(|| self.process.cmp(&other.process))
            .then_with(|| self.target.cmp(&other.target))
    }
}

/// Exact counts of repeated work across every process of one run.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub git_processes: u64,
    pub config_loads: u64,
    pub cargo_metadata_calls: u64,
    pub rustc_version_calls: u64,
    pub list_calls: u64,
    pub worker_processes: u64,
    pub case_temp_dirs: u64,
    pub poll_wakeups: u64,
    /// Input sets materialized. Leaves using the same file proof within
    /// one listing count once. A fresh confirmation counts separately.
    pub input_snapshots: u64,
    /// Files whose content the index of the checkout could not vouch for.
    pub files_hashed: u64,
    /// Ignored inventories Git listed. The views of one moment share one.
    pub ignored_inventories: u64,
    /// Ignored walks taken. Requests with the same filters in one look share one.
    pub ignored_walks: u64,
    /// Folders the ignored walks and package readers enumerated on disk.
    pub ignored_folder_reads: u64,
    /// Package records the ignored walks read from disk.
    pub ignored_record_reads: u64,
    /// Ignored files whose stamps the ignored walks took, one by one.
    pub ignored_files_stamped: u64,
    pub child_processes: u64,
    pub re_execs: u64,
}

impl Counts {
    pub fn is_zero(&self) -> bool {
        *self == Self::default()
    }

    pub fn merge(&mut self, other: &Self) {
        self.git_processes = self.git_processes.saturating_add(other.git_processes);
        self.config_loads = self.config_loads.saturating_add(other.config_loads);
        self.cargo_metadata_calls = self
            .cargo_metadata_calls
            .saturating_add(other.cargo_metadata_calls);
        self.rustc_version_calls = self
            .rustc_version_calls
            .saturating_add(other.rustc_version_calls);
        self.list_calls = self.list_calls.saturating_add(other.list_calls);
        self.worker_processes = self.worker_processes.saturating_add(other.worker_processes);
        self.case_temp_dirs = self.case_temp_dirs.saturating_add(other.case_temp_dirs);
        self.poll_wakeups = self.poll_wakeups.saturating_add(other.poll_wakeups);
        self.input_snapshots = self.input_snapshots.saturating_add(other.input_snapshots);
        self.files_hashed = self.files_hashed.saturating_add(other.files_hashed);
        self.ignored_inventories = self
            .ignored_inventories
            .saturating_add(other.ignored_inventories);
        self.ignored_walks = self.ignored_walks.saturating_add(other.ignored_walks);
        self.ignored_folder_reads = self
            .ignored_folder_reads
            .saturating_add(other.ignored_folder_reads);
        self.ignored_record_reads = self
            .ignored_record_reads
            .saturating_add(other.ignored_record_reads);
        self.ignored_files_stamped = self
            .ignored_files_stamped
            .saturating_add(other.ignored_files_stamped);
        self.child_processes = self.child_processes.saturating_add(other.child_processes);
        self.re_execs = self.re_execs.saturating_add(other.re_execs);
    }
}

/// Spans and counts carried back from a worker or coordinator to its parent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TracePacket {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<StageSpan>,
    #[serde(default, skip_serializing_if = "Counts::is_zero")]
    pub counts: Counts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exited_us: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omitted: bool,
}

impl TracePacket {
    pub fn omitted_only() -> Self {
        Self {
            omitted: true,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.stages.is_empty() && self.counts.is_zero() && self.exited_us.is_none() && !self.omitted
    }

    pub fn merge(&mut self, other: Self) {
        self.stages.extend(other.stages);
        self.counts.merge(&other.counts);
        self.omitted |= other.omitted;
    }

    pub fn sort(&mut self) {
        self.stages.sort_by(StageSpan::compare);
    }
}

/// Pre-exec trace carried across an in-place restart of the same process.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreExec {
    pub packet: TracePacket,
    pub re_exec_start_us: u64,
}

/// Monotonic origin and role passed from a parent process to a restarted or child process.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceSeed {
    pub origin_us: u64,
    pub role: ProcessRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launched_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_exec: Option<PreExec>,
}

pub(crate) fn us_to_ms(us: u64) -> f64 {
    (us as f64) / 1000.0
}
