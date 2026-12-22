//! The machine off Linux, from `sysinfo`: the threads, the memory and, on macOS, the load average.
//! These platforms expose no memory pressure the queue can read, so pressure is absent, never 0.

use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::Machine;
use std::path::Path;
use std::time::Duration;
use sysinfo::System;

/// The queue uses bytes where there is no Linux memory controller.
pub(crate) fn runner_minimum_bytes() -> u64 {
    1
}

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

/// Whether this host keeps the machine CPU counters a lease's share is measured against: Windows
/// keeps the kernel's idle, kernel and user times; macOS keeps none in that form.
pub const CPU_COUNTERS: bool = cfg!(windows);

/// The machine's CPU time so far, from the kernel's idle, kernel and user times summed over every
/// processor, in 100 ns units. Kernel time includes idle time, so the busy time is kernel plus
/// user less idle.
#[cfg(windows)]
pub fn cpu_ticks() -> Result<fastgate_base::kernel_files::CpuTicks> {
    let (idle, kernel, user) = winsafe::GetSystemTimes()
        .map_err(|e| unread(format!("the machine's CPU times could not be read: {e}")))?;
    cpu_ticks_from(
        u64::from(idle),
        u64::from(kernel),
        u64::from(user),
        winsafe::GetSystemInfo().dwNumberOfProcessors,
    )
}

/// This platform tells no process what its ended children used, so its own CPU time is unknown.
pub(crate) fn own_cpu_us() -> Option<u64> {
    None
}

/// Machine CPU counters with no live runnable-thread count on this platform.
pub fn cpu_ticks_and_running() -> Result<(fastgate_base::kernel_files::CpuTicks, Option<u32>)> {
    Ok((cpu_ticks()?, None))
}

/// The machine's CPU time so far. This platform keeps no counters in the form a lease's share is
/// measured against, so the reading fails rather than guess.
#[cfg(not(windows))]
pub fn cpu_ticks() -> Result<fastgate_base::kernel_files::CpuTicks> {
    Err(unread(
        "this platform keeps no machine CPU counters a lease is measured against",
    ))
}

/// The counters from the kernel's idle, kernel and user times. Kernel time includes idle time, so
/// idle above kernel time, or no processor, is a reading that cannot be right, and an error.
#[cfg_attr(not(windows), allow(dead_code))]
fn cpu_ticks_from(
    idle: u64,
    kernel: u64,
    user: u64,
    cpus: u32,
) -> Result<fastgate_base::kernel_files::CpuTicks> {
    if idle > kernel || cpus == 0 {
        return Err(unread(format!(
            "the machine's CPU times do not add up: idle {idle}, kernel {kernel}, {cpus} processors"
        )));
    }
    let total = kernel
        .checked_add(user)
        .ok_or_else(|| unread("the machine's CPU times overflowed"))?;
    Ok(fastgate_base::kernel_files::CpuTicks {
        busy: total - idle,
        total,
        cpus,
    })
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

/// Milliseconds since boot, including suspend. `sysinfo` counts whole seconds, which is longer than
/// the shortest window that the CPU is measured over.
#[cfg(windows)]
pub(crate) fn boot_ms() -> u64 {
    winsafe::GetTickCount64()
}

/// Milliseconds since boot, including suspend. `sysinfo` counts whole seconds, which is longer than
/// the shortest window that the CPU is measured over.
#[cfg(unix)]
pub(crate) fn boot_ms() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (now.tv_sec as u64)
        .saturating_mul(1_000)
        .saturating_add((now.tv_nsec as u64) / 1_000_000)
}

/// Directory watchers on these hosts have no close event. Touch the exact
/// unlocked file so subscribers wake after the lock has gone.
pub(crate) fn close_lease(
    file: fastgate_base::fs::record_lock::RecordLock,
    _explicit: bool,
) -> std::io::Result<()> {
    let file = file.unlock()?;
    let _ = file.set_modified(std::time::SystemTime::now());
    Ok(())
}

// Kqueue needs a watch on the entries themselves as well as the folder.
pub(crate) const ENTRY_WATCH: notify::RecursiveMode = notify::RecursiveMode::Recursive;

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

    #[test]
    fn busy_time_is_kernel_and_user_less_idle() {
        let ticks = super::cpu_ticks_from(60, 100, 40, 8).expect("adds up");
        assert_eq!((ticks.busy, ticks.total, ticks.cpus), (80, 140, 8));
    }

    #[test]
    fn idle_above_kernel_time_or_no_processor_is_an_error() {
        assert!(super::cpu_ticks_from(101, 100, 40, 8).is_err());
        assert!(super::cpu_ticks_from(1, 100, 40, 0).is_err());
        assert!(super::cpu_ticks_from(0, u64::MAX, 1, 8).is_err());
    }

    /// Another version of fastgate on this machine reads the same records with `sysinfo`'s clock.
    #[test]
    fn it_counts_from_the_same_moment_as_whole_seconds_do() {
        let seconds = sysinfo::System::uptime().expect("the uptime") * 1_000;
        let off = super::boot_ms().abs_diff(seconds);
        assert!(off <= 3_000, "{off} ms apart");
    }
}
