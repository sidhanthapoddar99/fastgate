//! The machine off Linux, from `sysinfo`: the threads, the memory and, on macOS, the load average.
//! These platforms expose no memory pressure the queue can read, so pressure is absent, never 0.

use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::Machine;
use std::path::Path;
use std::time::Duration;
use sysinfo::System;

pub fn probe() -> Result<Machine> {
    let system = memory_system()?;
    let total = system.total_memory();
    if total == 0 {
        return Err(unread("the kernel returned no total memory"));
    }
    let mut machine = Machine::fixed(own_threads()?, total, system.available_memory());
    machine.load1 = System::load_average().map_or(0.0, |load| load.one);
    Ok(machine)
}

/// This host's signals: no memory pressure is read here, and the load average only on macOS,
/// where the kernel keeps one, and only for the status view: no report judges a target by it.
pub fn signals() -> crate::signals::HostSignals {
    use crate::signals::{HostSignals, Signal};
    #[cfg(target_os = "macos")]
    let load = match System::load_average() {
        Ok(_) => Signal::Shown {
            basis: "the kernel's load average",
        },
        Err(why) => Signal::Unread(format!("the load average could not be read: {why}")),
    };
    #[cfg(not(target_os = "macos"))]
    let load = Signal::Absent;
    HostSignals {
        pressure: Signal::Absent,
        load,
    }
}

fn memory_system() -> Result<System> {
    let mut system = System::new().map_err(unread)?;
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
        .map_err(unread)
}

pub fn busy_threads(window: Duration) -> Result<f64> {
    let mut system = System::new().map_err(unread)?;
    system.refresh_cpu_usage();
    std::thread::sleep(window.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL));
    system.refresh_cpu_usage();
    let threads = own_threads()?;
    Ok(f64::from(system.global_cpu_usage()) * f64::from(threads) / 100.0)
}

/// No pressure file exists here, so every pressure reads as absent.
pub fn pressure(_: &Path, _: &str) -> Result<Option<f64>> {
    Ok(None)
}

/// No memory pressure is exposed here.
pub fn memory_pressure() -> Result<Option<f64>> {
    Ok(None)
}

/// The error for a machine fact `file` that could not be read.
pub fn unreadable(file: &Path, why: &str) -> Box<Diagnostic> {
    Diagnostic::io(&code::MACHINE_UNREADABLE, file, "read", &why).boxed()
}

fn unread(why: impl std::fmt::Display) -> Box<Diagnostic> {
    Diagnostic::error(&code::MACHINE_UNREADABLE, why.to_string()).into()
}
