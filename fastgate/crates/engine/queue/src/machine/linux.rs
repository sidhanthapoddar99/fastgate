//! The Linux half of the machine: `/proc`, pressure stall information and the cgroup tree.

mod containers;
pub use containers::service_containers;

use fastgate_base::kernel_files::{self, CpuTicks};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::isolation::systemd::cgroup::usage::Usage;
use fastgate_schedule::model::Machine;
use std::path::Path;

/// Each parallel command has a capture slice under the session. Its own
/// target slices descend from there. Resolve the process once, before PID reuse.
pub fn worker_slice(pid: u32, tick: u64) -> Option<std::path::PathBuf> {
    let scope = fastgate_exec::isolation::systemd::cgroup::of_process(pid).ok()?;
    let slice = scope.parent()?;
    (scope.extension()? == "scope"
        && slice.extension()? == "slice"
        && super::procs::same_process(pid, tick))
    .then(|| slice.to_owned())
}

/// The cgroup controller accounts for memory in whole pages.
pub(crate) fn runner_minimum_bytes() -> u64 {
    rustix::param::page_size() as u64
}

/// Where the kernel reports memory.
pub const MEMINFO: &str = "/proc/meminfo";
const LOADAVG: &str = "/proc/loadavg";
/// The kernel's pressure files.
pub const MEMORY_PSI: &str = "/proc/pressure/memory";
pub const CPU_PSI: &str = "/proc/pressure/cpu";
pub const IO_PSI: &str = "/proc/pressure/io";

/// Reads the machine's state now.
pub fn probe() -> fastgate_diag::Result<Machine> {
    let meminfo = read(Path::new(MEMINFO))?;
    let field = |name: &str| {
        kernel_files::meminfo(&meminfo, name)
            .ok_or_else(|| unreadable(Path::new(MEMINFO), &format!("no `{name}` in kB")))
    };
    let loadavg = read(Path::new(LOADAVG))?;
    Ok(Machine {
        threads: cpu_ticks()?.cpus,
        memory_total: field("MemTotal")?,
        memory_available: field("MemAvailable")?,
        load1: kernel_files::load1(&loadavg)
            .ok_or_else(|| unreadable(Path::new(LOADAVG), "no load average"))?,
        busy_threads: 0.0,
        cpu_window_ms: None,
        allowed: None,
        memory_full10: memory_pressure()?,
    })
}

/// Whether this host keeps memory pressure and a load average, read from the kernel's files.
pub fn signals() -> crate::signals::HostSignals {
    use crate::signals::{HostSignals, Signal};
    let pressure = match pressure(Path::new(MEMORY_PSI), "full") {
        Ok(Some(_)) => Signal::Read { basis: MEMORY_PSI },
        Ok(None) => Signal::Absent,
        Err(d) => Signal::Unread(d.cause.clone()),
    };
    let load = match read(Path::new(LOADAVG)).map(|text| kernel_files::load1(&text)) {
        Ok(Some(_)) => Signal::Read { basis: LOADAVG },
        Ok(None) => Signal::Unread(format!("{LOADAVG} has no load average")),
        Err(d) => Signal::Unread(d.cause.clone()),
    };
    HostSignals { pressure, load }
}

/// The machine's swap, `SwapTotal` and `SwapFree` in bytes. Both are 0 on a machine with no swap.
pub fn swap() -> fastgate_diag::Result<(u64, u64)> {
    let meminfo = read(Path::new(MEMINFO))?;
    let field = |name: &str| {
        kernel_files::meminfo(&meminfo, name)
            .ok_or_else(|| unreadable(Path::new(MEMINFO), &format!("no `{name}` in kB")))
    };
    Ok((field("SwapTotal")?, field("SwapFree")?))
}

const STAT: &str = "/proc/stat";

/// The threads the whole machine kept busy over the next `window`, for a reader with no queue to
/// keep readings in.
pub fn busy_threads(window: std::time::Duration) -> fastgate_diag::Result<f64> {
    let first = cpu_ticks()?;
    std::thread::sleep(window);
    let then = cpu_ticks()?;
    let total = then.total.saturating_sub(first.total).max(1) as f64;
    let busy = then.busy.saturating_sub(first.busy) as f64;
    Ok(busy / total * f64::from(then.cpus))
}

/// The threads this process may run on, which honours its CPU affinity and a cgroup CPU quota as
/// they were at its first question.
pub fn own_threads() -> fastgate_diag::Result<u32> {
    let n = fastgate_base::threads::own()
        .map_err(|e| unreadable(Path::new("/proc/self/status"), &e.to_string()))?;
    Ok(u32::try_from(n.get()).unwrap_or(u32::MAX))
}

/// The memory available now, when this host has no `MemAvailable` file for a launcher to read.
/// Linux has one, so the launcher reads its watch's file.
pub fn available_memory() -> Option<Result<u64, String>> {
    None
}

/// Whether this host keeps the machine CPU counters a lease's share is measured against.
pub const CPU_COUNTERS: bool = true;

/// The machine's CPU time so far, from `/proc/stat`.
pub fn cpu_ticks() -> fastgate_diag::Result<CpuTicks> {
    let text = read(Path::new(STAT))?;
    kernel_files::cpu_stat(&text)
        .ok_or_else(|| unreadable(Path::new(STAT), "no `cpu` line with 8 fields"))
}

/// The machine's CPU time so far and currently runnable thread count, from one `/proc/stat` read.
pub(crate) fn cpu_ticks_and_running(
    allowed: &mut Vec<u32>,
) -> fastgate_diag::Result<(CpuTicks, Option<u32>)> {
    let text = read(Path::new(STAT))?;
    let host = kernel_files::cpu_stat(&text)
        .ok_or_else(|| unreadable(Path::new(STAT), "no `cpu` line with 8 fields"))?;
    if allowed.is_empty() || allowed.len() == host.cpus as usize {
        allowed.clear();
        return Ok((host, kernel_files::running_threads(&text)));
    }
    let ticks = kernel_files::cpu_stat_on(&text, allowed)
        .ok_or_else(|| unreadable(Path::new(STAT), "missing counters for an allowed CPU"))?;
    Ok((ticks, None))
}

/// What this process and its children have used so far, in microseconds.
pub(crate) fn own_cpu_us() -> Option<u64> {
    fastgate_base::own_cpu::used_us()
}

pub(crate) fn memory_pressure() -> fastgate_diag::Result<Option<f64>> {
    pressure(Path::new(MEMORY_PSI), "full")
}

/// A pressure reading, or `None` on a kernel built without pressure accounting. A file that is
/// there but cannot be read or understood is an error: the pressure stop would be off unseen.
pub fn pressure(file: &Path, line: &str) -> fastgate_diag::Result<Option<f64>> {
    let text = match fastgate_base::bounded_io::text(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unreadable(file, &e.to_string())),
    };
    kernel_files::pressure_avg10(&text, line)
        .map(Some)
        .ok_or_else(|| unreadable(file, &format!("no `{line}` line with `avg10`")))
}

pub(crate) use fastgate_exec::isolation::systemd::cgroup::ROOT as CGROUP_ROOT;

/// Reads the usage of the cgroup at `dir`.
pub fn usage(dir: &Path) -> Option<Usage> {
    fastgate_exec::isolation::systemd::cgroup::usage::read(dir)
}

pub(crate) fn cpu_usage(dir: &Path) -> Option<u64> {
    fastgate_base::bounded_io::text(&dir.join("cpu.stat"))
        .ok()
        .and_then(|t| kernel_files::cpu_usage_usec(&t))
}

fn read(file: &Path) -> fastgate_diag::Result<String> {
    fastgate_base::bounded_io::text(file).map_err(|e| unreadable(file, &e.to_string()))
}

/// The kernel's boot ID, read once for the life of the process. A failure names the file it is
/// read from.
pub fn boot_id() -> Result<&'static str, (&'static Path, std::io::Error)> {
    fastgate_base::process::linux::boot_id()
        .map_err(|e| (Path::new(fastgate_base::proc::BOOT_ID), e))
}

pub(crate) fn unreadable(file: &Path, why: &str) -> Box<Diagnostic> {
    Diagnostic::io(&code::MACHINE_UNREADABLE, file, "read", &why).boxed()
}

/// inotify reports the last writable close. An implicit drop must leave
/// the lock alive while the systemd client holds a copy.
pub(crate) fn close_lease(
    file: fastgate_base::fs::record_lock::RecordLock,
    explicit: bool,
) -> std::io::Result<()> {
    if explicit {
        file.unlock()?;
    }
    Ok(())
}

pub(crate) const ENTRY_WATCH: notify::RecursiveMode = notify::RecursiveMode::NonRecursive;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machine_probes() {
        let m = probe().expect("the probe reads /proc");
        assert!(m.threads >= 1);
        assert!(m.memory_total >= m.memory_available);
        assert!(m.memory_available > 0);
    }

    #[test]
    fn pressure_that_cannot_be_understood_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        let file = dir.path().join("memory");
        assert_eq!(pressure(&file, "full").expect("absent is fine"), None);
        std::fs::write(&file, "some avg10=1.5 avg60=0 avg300=0 total=1\n").expect("write");
        assert!(
            pressure(&file, "full").is_err(),
            "a missing line is not zero pressure"
        );
        std::fs::write(&file, "full avg10=2.50 avg60=0 avg300=0 total=1\n").expect("write");
        assert_eq!(pressure(&file, "full").expect("reads"), Some(2.5));
    }

    #[test]
    fn pressure_that_is_not_a_finite_share_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        let file = dir.path().join("memory");
        for bad in ["NaN", "inf", "-1.0", "250.0"] {
            std::fs::write(
                &file,
                format!("full avg10={bad} avg60=0 avg300=0 total=1\n"),
            )
            .expect("write");
            assert!(pressure(&file, "full").is_err(), "avg10={bad}");
        }
    }

    #[test]
    fn a_cgroup_path_maps_under_the_cgroup_root() {
        use fastgate_exec::isolation::systemd::cgroup::dir as cgroup_dir;
        assert_eq!(
            cgroup_dir("/user.slice/a.scope"),
            Path::new("/sys/fs/cgroup/user.slice/a.scope")
        );
        assert_eq!(cgroup_dir("/"), Path::new("/sys/fs/cgroup"));
    }
}
