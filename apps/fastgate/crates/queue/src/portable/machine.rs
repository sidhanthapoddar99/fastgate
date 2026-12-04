//! Host resources used for portable, advisory admission.

use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use serde::Serialize;
use std::{path::Path, time::Duration};
use sysinfo::System;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Machine {
    pub threads: u32,
    pub memory_total: u64,
    pub memory_available: u64,
    pub load1: f64,
    pub busy_threads: f64,
    pub memory_full10: Option<f64>,
}

impl Machine {
    pub fn fixed(threads: u32, memory_total: u64, memory_available: u64) -> Self {
        Self {
            threads,
            memory_total,
            memory_available,
            load1: 0.0,
            busy_threads: 0.0,
            memory_full10: None,
        }
    }
}

pub mod cgroup {
    /// Bounds represented by the shared planner. No cgroup bounds are produced here.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CgroupMemory {
        pub max: u64,
        pub used: u64,
    }

    impl CgroupMemory {
        pub fn room(&self) -> u64 {
            self.max.saturating_sub(self.used)
        }
    }
}

pub fn probe() -> Result<Machine> {
    let system = memory_system()?;
    let total = system.total_memory();
    if total == 0 {
        return Err(unreadable("the kernel returned no total memory"));
    }
    let mut machine = Machine::fixed(own_threads()?, total, system.available_memory());
    machine.load1 = System::load_average().map_or(0.0, |load| load.one);
    Ok(machine)
}

fn memory_system() -> Result<System> {
    let mut system = System::new().map_err(unreadable)?;
    system.refresh_memory();
    Ok(system)
}

pub fn swap() -> Result<(u64, u64)> {
    let system = memory_system()?;
    Ok((system.total_swap(), system.free_swap()))
}

pub fn own_threads() -> Result<u32> {
    std::thread::available_parallelism()
        .map(|count| u32::try_from(count.get()).unwrap_or(u32::MAX))
        .map_err(unreadable)
}

pub fn busy_threads(window: Duration) -> Result<f64> {
    let mut system = System::new().map_err(unreadable)?;
    system.refresh_cpu_usage();
    std::thread::sleep(window.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL));
    system.refresh_cpu_usage();
    let threads = own_threads()?;
    Ok(f64::from(system.global_cpu_usage()) * f64::from(threads) / 100.0)
}

pub fn host() -> Option<String> {
    System::host_name().ok()
}

pub fn pressure(_: &Path, _: &str) -> Result<Option<f64>> {
    Ok(None)
}

pub fn unreadable(why: impl std::fmt::Display) -> Box<Diagnostic> {
    Diagnostic::error(&code::MACHINE_UNREADABLE, why.to_string()).into()
}
