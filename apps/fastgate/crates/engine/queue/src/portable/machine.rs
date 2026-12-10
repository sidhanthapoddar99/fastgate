//! Host resources used for portable, advisory admission.

use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::Machine;
use std::{path::Path, time::Duration};
use sysinfo::System;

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

/// This host's signals: no memory pressure is read here, and the load average only on macOS,
/// where the kernel keeps one.
pub fn signals() -> crate::signals::HostSignals {
    use crate::signals::{HostSignals, Signal};
    #[cfg(target_os = "macos")]
    let load = match System::load_average() {
        Ok(_) => Signal::Read {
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
