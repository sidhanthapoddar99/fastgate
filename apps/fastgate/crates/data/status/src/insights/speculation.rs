//! Historical status payload read by the TUI.

use serde::{Deserialize, Serialize};

/// Cumulative observations for a project. A run whose CPU could not be measured is counted
/// separately, so the measured CPU can be shown as a floor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    pub runs: u64,
    pub cpu_usec: u64,
    pub unmeasured_runs: u64,
    pub foreground_hits: u64,
}
