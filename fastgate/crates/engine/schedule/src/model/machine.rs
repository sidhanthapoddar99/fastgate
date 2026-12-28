//! The machine as a plan sees it: its threads and memory, what is free now, and the cgroup bounds
//! above a process. The queue reads these numbers from the host; here they are only data.

use serde::Serialize;

/// Memory pressure, as `full avg10`, at or above which nothing new starts on a machine that is short
/// of memory: a tenth of the time, all that a busy core had to do was stalled on memory.
pub const PRESSURE_STOP: f64 = 10.0;

/// The memory pressure `full10` when it holds new work back, on a machine with `total` bytes of
/// which `available` are. The kernel's number also counts a program that stalls only at the limit of
/// its own cgroup, such as a container with a memory limit, and one is enough on idle cores. More
/// free memory does not help that one. A machine that is short itself has little available.
pub fn stalls(total: u64, available: u64, full10: Option<f64>) -> Option<f64> {
    full10.filter(|full| *full >= PRESSURE_STOP && available < total / 4)
}

/// What the probe read. Every process on the machine reads the same host files, so they all plan
/// from the same numbers; a cgroup limit on one process binds that process alone.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Machine {
    /// The CPUs available to this admission, when fewer than the host has.
    #[serde(skip)]
    pub allowed: Option<u32>,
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
    /// `full avg10` of memory pressure: the share of time that busy cores only stalled on memory.
    pub memory_full10: Option<f64>,
}

impl Machine {
    /// The memory pressure that holds new work back, by [`stalls`].
    pub fn stalls(&self) -> Option<f64> {
        stalls(self.memory_total, self.memory_available, self.memory_full10)
    }

    /// A machine with these numbers, idle and without pressure, for tests and examples.
    pub fn fixed(threads: u32, memory_total: u64, memory_available: u64) -> Self {
        Self {
            threads,
            memory_total,
            memory_available,
            load1: 0.0,
            busy_threads: 0.0,
            cpu_window_ms: None,
            allowed: None,
            memory_full10: None,
        }
    }
}

/// A cgroup's hard limit and the current charge less clean reclaimable files.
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
