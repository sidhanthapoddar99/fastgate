//! The machine as a plan sees it: its threads and memory, what is free now, and the cgroup bounds
//! above a process. The queue reads these numbers from the host; here they are only data.

use serde::Serialize;

/// What the probe read. Every process on the machine reads the same host files, so they all plan
/// from the same numbers; a cgroup limit on one process binds that process alone.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Machine {
    /// The host's online CPUs, the same for every process. A caller's own CPU affinity or quota
    /// bounds only its own runs.
    pub threads: u32,
    /// Bytes of RAM, `MemTotal`.
    pub memory_total: u64,
    /// Bytes available now, `MemAvailable`.
    pub memory_available: u64,
    /// The one-minute load average, shown only: it lags a minute, so admission never reads it.
    pub load1: f64,
    /// The CPU the whole machine kept busy over the queue's last sampling window, in threads.
    /// The probe leaves it 0; the queue's CPU sampler sets it before a plan is made.
    pub busy_threads: f64,
    /// Length of the measured host interval. A probe or an instantaneous count gives none,
    /// so the planner cannot mistake a missing reading for an idle machine.
    #[serde(skip)]
    pub cpu_window_ms: Option<u64>,
    /// `full avg10` of memory pressure: the share of time every task stalled on memory.
    pub memory_full10: Option<f64>,
}

impl Machine {
    /// A machine with these numbers, idle and without pressure, for tests and examples.
    pub fn fixed(threads: u32, memory_total: u64, memory_available: u64) -> Self {
        Self {
            threads,
            memory_total,
            memory_available,
            load1: 0.0,
            busy_threads: 0.0,
            cpu_window_ms: None,
            memory_full10: None,
        }
    }
}

/// A cgroup's hard limit and the bytes the kernel currently charges to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CgroupMemory {
    pub max: u64,
    pub used: u64,
}

impl CgroupMemory {
    /// The memory the limit leaves free now.
    pub fn room(&self) -> u64 {
        self.max.saturating_sub(self.used)
    }
}
