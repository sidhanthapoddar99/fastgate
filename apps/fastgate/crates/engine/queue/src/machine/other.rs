//! The machine off Linux, from `sysinfo`: the threads, the memory and, on macOS, the load average.
//! These platforms expose no memory pressure the queue can read, so pressure is absent, never 0.

use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::Machine;
use std::path::Path;
use std::time::Duration;
use sysinfo::System;

/// This host's name, where the platform gives one.
pub fn host() -> Option<String> {
    System::host_name().ok()
}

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

/// Where Linux keeps its memory counters. No such file exists here, so a reading taken from it
/// fails with its path named, never a guessed amount.
pub const MEMINFO: &str = "/proc/meminfo";

/// Where Linux keeps its memory pressure. [`pressure`] reads every file here as absent.
pub const MEMORY_PSI: &str = "/proc/pressure/memory";

/// Where Linux mounts its cgroup tree. No path here starts with it, so no record that names a
/// folder under it is taken as this host's.
pub(crate) const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// The memory available now, from `sysinfo`, because this host has no `MemAvailable` file for a
/// launcher to read.
pub fn available_memory() -> Option<std::result::Result<u64, String>> {
    Some(
        memory_system()
            .map(|system| system.available_memory())
            .map_err(|d| d.cause),
    )
}

/// Whether this host keeps the machine CPU counters a lease's share is measured against.
pub const CPU_COUNTERS: bool = false;

/// The machine's CPU time so far. This platform keeps no counters in the form a lease's share is
/// measured against, so the reading fails rather than guess.
pub fn cpu_ticks() -> Result<fastgate_base::kernel_files::CpuTicks> {
    Err(unread(
        "this platform keeps no machine CPU counters a lease is measured against",
    ))
}

/// No cgroup exists here, so no usage is read for one.
pub fn usage(_: &Path) -> Option<fastgate_exec::isolation::outcome::Usage> {
    None
}

/// No cgroup exists here, so no CPU time is read for one.
pub(crate) fn cpu_usage(_: &Path) -> Option<u64> {
    None
}

/// The error for a machine fact `file` that could not be read.
pub fn unreadable(file: &Path, why: &str) -> Box<Diagnostic> {
    Diagnostic::io(&code::MACHINE_UNREADABLE, file, "read", &why).boxed()
}

fn unread(why: impl std::fmt::Display) -> Box<Diagnostic> {
    Diagnostic::error(&code::MACHINE_UNREADABLE, why.to_string()).into()
}

/// The token of this boot, or the error that it could not be read, naming what was read.
pub fn boot_id() -> std::result::Result<&'static str, (&'static std::path::Path, std::io::Error)> {
    fastgate_base::process::boot_id().map_err(|e| (std::path::Path::new("the boot ID"), e))
}

/// Seconds since boot as the host reports them, in milliseconds.
pub(crate) fn boot_ms() -> u64 {
    sysinfo::System::uptime().unwrap_or(0).saturating_mul(1000)
}

#[cfg(test)]
mod tests {
    /// The launcher's floor reads this host's own available memory, which is never zero on a
    /// running machine and never more than it has.
    #[test]
    fn available_memory_is_read_from_the_host() {
        let available = super::available_memory()
            .expect("this host reads available memory itself")
            .expect("readable");
        let total = super::memory_system().expect("readable").total_memory();
        assert!(
            available > 0 && available <= total,
            "{available} of {total}"
        );
    }
}
