//! The machine's live state: its threads, its memory, what is free now, its load and pressure,
//! and the cgroup limits above a process. Every process reads the same host numbers, so they all
//! plan alike; what binds one process alone, its affinity or a cgroup above it, bounds its own runs. Linux only: elsewhere the probe is an error, never a guess.

pub mod cgroup;
pub(crate) mod group;
pub mod members;
pub mod procs;

use fastgate_base::kernel_files::{self, CpuTicks};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::model::Machine;
use serde::Serialize;
use std::path::{Path, PathBuf};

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
        memory_full10: memory_pressure()?,
    })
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

/// The threads this process may run on, which honours its CPU affinity and a cgroup CPU quota.
pub fn own_threads() -> fastgate_diag::Result<u32> {
    let n = std::thread::available_parallelism()
        .map_err(|e| unreadable(Path::new("/proc/self/status"), &e.to_string()))?;
    Ok(u32::try_from(n.get()).unwrap_or(u32::MAX))
}

/// The machine's CPU time so far, from `/proc/stat`.
pub fn cpu_ticks() -> fastgate_diag::Result<CpuTicks> {
    let text = read(Path::new(STAT))?;
    kernel_files::cpu_stat(&text)
        .ok_or_else(|| unreadable(Path::new(STAT), "no `cpu` line with 8 fields"))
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

/// The folder of a cgroup path such as `/user.slice/x.scope`.
pub fn cgroup_dir(rel: &str) -> PathBuf {
    Path::new(CGROUP_ROOT).join(rel.trim_start_matches('/'))
}

/// What a cgroup holds now: its memory, its peak and its CPU time. `None` once the cgroup is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// Bytes in use that the kernel cannot simply drop: `memory.current` less the inactive page
    /// cache, which it gives back on demand. A build that reads gigabytes of files is not charged
    /// for keeping them cached.
    pub memory: u64,
    /// `memory.peak`, which counts cache too: an upper bound.
    pub peak: Option<u64>,
    pub cpu_usec: Option<u64>,
}

/// Reads the usage of the cgroup at `dir`.
pub fn usage(dir: &Path) -> Option<Usage> {
    usage_with(|name| fastgate_base::bounded_io::text(&dir.join(name)).ok())
}

/// Read a counter while the worker is inside the queue's existing filesystem cutoff.
pub(crate) fn retirement_file(
    group: &rustix::fd::OwnedFd,
    name: &str,
) -> std::io::Result<Option<String>> {
    let cutoff = fastgate_base::bounded_io::call_cutoff()
        .ok_or_else(fastgate_base::bounded_io::read_timeout)?;
    fastgate_exec::isolation::systemd::cgroup::retirement_file(group, name, cutoff)
}

/// The caller holds the cgroup identity. A lost optional sample is discarded.
pub(crate) fn usage_from_pin(group: &rustix::fd::OwnedFd) -> Option<Usage> {
    let group = group.try_clone().ok()?;
    fastgate_base::bounded_io::with_deadline(move || {
        Ok(usage_with(|name| {
            crate::machine::retirement_file(&group, name).ok().flatten()
        }))
    })
    .ok()
    .flatten()
}

fn usage_with(read: impl Fn(&str) -> Option<String>) -> Option<Usage> {
    let before = kernel_files::count(&read("memory.current")?)?;
    let inactive = kernel_files::keyed(&read("memory.stat")?, "inactive_file")?;
    let after = kernel_files::count(&read("memory.current")?)?;
    // If memory grew or shrank while reading the cache, keep the larger observation.
    let memory = before.max(after).saturating_sub(inactive);
    let peak = read("memory.peak").and_then(|t| kernel_files::count(&t));
    let cpu_usec = read("cpu.stat").and_then(|t| kernel_files::cpu_usage_usec(&t));
    Some(Usage {
        memory,
        peak,
        cpu_usec,
    })
}

pub(crate) fn cpu_usage(dir: &Path) -> Option<u64> {
    fastgate_base::bounded_io::text(&dir.join("cpu.stat"))
        .ok()
        .and_then(|t| kernel_files::cpu_usage_usec(&t))
}

fn read(file: &Path) -> fastgate_diag::Result<String> {
    fastgate_base::bounded_io::text(file).map_err(|e| unreadable(file, &e.to_string()))
}

pub(crate) fn unreadable(file: &Path, why: &str) -> Box<Diagnostic> {
    Diagnostic::io(&code::MACHINE_UNREADABLE, file, "read", &why).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_sample_needs_both_current_and_reclaimable_cache() {
        let dir = tempfile::tempdir().expect("temp");
        let current = dir.path().join("memory.current");
        let stat = dir.path().join("memory.stat");
        std::fs::write(&current, "1234").expect("current");
        assert!(usage(dir.path()).is_none());
        std::fs::write(&stat, "file 100").expect("incomplete cache stats");
        assert!(usage(dir.path()).is_none());
        std::fs::write(&stat, "inactive_file 100").expect("complete cache stats");
        assert_eq!(usage(dir.path()).expect("sample").memory, 1134);
        std::fs::remove_file(current).expect("gone");
        assert!(usage(dir.path()).is_none());
    }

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
        assert_eq!(
            cgroup_dir("/user.slice/a.scope"),
            PathBuf::from("/sys/fs/cgroup/user.slice/a.scope")
        );
        assert_eq!(cgroup_dir("/"), PathBuf::from("/sys/fs/cgroup"));
    }
}
