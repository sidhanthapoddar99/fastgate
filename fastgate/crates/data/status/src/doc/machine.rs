//! The machine, fastgate's share of it, what fastgate can use on it, and the remote hosts.

use serde::{Deserialize, Serialize};

/// The machine now. A number that could not be read is `None`, and `notes` says why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    /// The host's online CPUs.
    pub threads: u32,
    /// The CPU the whole machine kept busy over the last window, in threads.
    pub busy_threads: Option<f64>,
    /// The one-minute load average.
    pub load1: f64,
    /// Last recorded RAM cache sizes across checkouts, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_cache: Option<fastgate_queue::builds::Usage>,
    pub memory_total: u64,
    /// `MemAvailable`.
    pub memory_available: u64,
    pub swap_total: Option<u64>,
    pub swap_free: Option<u64>,
    pub pressure: Pressure,
    /// Why a value above is unknown, one line each.
    pub notes: Vec<String>,
}

/// The kernel's pressure stall averages over 10 seconds, in percent. `None` when the kernel has
/// no pressure accounting or the file cannot be read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pressure {
    pub cpu_some10: Option<f64>,
    pub memory_some10: Option<f64>,
    pub memory_full10: Option<f64>,
    pub io_some10: Option<f64>,
    pub io_full10: Option<f64>,
}

/// fastgate's own use: the sum over its running runs' slices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Share {
    /// Read with the queue, on its clock.
    #[serde(flatten)]
    pub clock: crate::doc::Clock,
    /// Runs that hold a lease. A claim, such as on a run's outputs, is part of its run, not a run.
    pub runs: u32,
    /// Runs whose slice could not be measured, the unreadable leases included. A run inside a live
    /// parent's grant is measured within its parent's slice, so it is never counted here. While
    /// any is, the totals are unknown and the measured sums are a floor.
    pub unmeasured: u32,
    /// Leases the queue holds but could not read. Their project and use are unknown, so while
    /// any is, every project's use is unknown too.
    pub unreadable_leases: u32,
    /// The grants admission charges to the machine for these runs. A run inside a live parent's
    /// grant is left out, because the parent's grant already holds it.
    pub threads_granted: u32,
    pub memory_granted: u64,
    /// The CPU every run kept busy, in threads; `None` while a run is unmeasured. A nested run's
    /// use is inside its parent's, so it is counted once.
    pub cpu_threads: Option<f64>,
    /// The memory every run uses now; `None` while a run is unmeasured.
    pub memory: Option<u64>,
    /// The sums over the measured runs alone.
    pub cpu_threads_measured: f64,
    pub memory_measured: u64,
    pub projects: Vec<ShareRow>,
}

/// One project's share.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShareRow {
    pub project: String,
    pub runs: u32,
    /// How many of its runs hold a grant of their own, as admission charges them. The rest are
    /// inside other runs' grants, and their use is measured there.
    pub charged_runs: u32,
    pub threads_granted: u32,
    pub memory_granted: u64,
    /// Its runs' use; `None` while one is unmeasured, and when every run is inside another
    /// project's run, whose slice measures it, so such a project never reads as idle.
    pub cpu_threads: Option<f64>,
    pub memory: Option<u64>,
    /// The other projects whose runs hold some of its runs, and their use, in name order.
    pub counted_in: Vec<String>,
}

/// One reading of the machine and fastgate's use, for the charts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub at_ms: u64,
    pub busy_threads: Option<f64>,
    pub memory_available: Option<u64>,
    pub fastgate_cpu: Option<f64>,
    pub fastgate_memory: Option<u64>,
}

/// The local clock, so a reader that cannot ask the system can say `14:27` and "today".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalTime {
    /// The offset from UTC and each change of it over the kept days, oldest first.
    pub offsets: Vec<UtcOffset>,
}

/// From this moment until the next one, the local clock is this many minutes ahead of UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UtcOffset {
    pub from_ms: i64,
    pub minutes: i32,
}

/// Something fastgate can use on this machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capability {
    /// A stable name, such as `io-accounting`.
    pub name: String,
    /// What it is, in a few words.
    pub title: String,
    pub state: Switch,
    /// What is in use now, or why it is off or unknown.
    pub detail: String,
    /// The command that turns it on, when one exists and it is off.
    pub enable: Option<String>,
    /// What a person still has to do, when that command has done its part and it is off until
    /// then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits_for: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Switch {
    On,
    Off,
    Unknown,
}

/// The remote hosts. Until remote runs exist, none is configured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Remote {
    /// `none-configured` until remote runs exist.
    pub state: String,
    pub hosts: Vec<String>,
}

impl Remote {
    /// The remote part while fastgate has no remote runs.
    pub fn none_configured() -> Self {
        Self {
            state: "none-configured".into(),
            hosts: Vec::new(),
        }
    }
}
