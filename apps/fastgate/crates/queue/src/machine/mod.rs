//! The machine's live state: its threads, its memory, what is free now, its load and pressure,
//! and the cgroup limits above a process. Every process reads the same host numbers, so they all
//! plan alike; what binds one process alone, its affinity or a cgroup above it, bounds its own runs. Linux only: elsewhere the probe is an error, never a guess.

pub mod cgroup;
pub(crate) mod group;
pub mod members;
pub(crate) mod parse;
pub mod procs;

pub use parse::{CpuTicks, start_time};

use fastgate_diag::{Diagnostic, codes::queue as code};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// What the probe read. Every process on the machine reads the same host files, so they all plan
/// from the same numbers; a cgroup limit on one process binds that process alone, and [`cgroup`] reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Machine {
    /// The host's online CPUs, the same for every process. A caller's own CPU affinity or quota
    /// bounds only its own runs, through [`own_threads`].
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
    /// `full avg10` of memory pressure: the share of time every task stalled on memory.
    pub memory_full10: Option<f64>,
}

impl Machine {
    /// The hardware floor for opt-in background work.
    pub fn supports_speculation(&self) -> bool {
        self.threads >= 8 && self.memory_total >= 16 << 30
    }

    /// A machine with these numbers, idle and without pressure, for tests and examples.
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
        parse::meminfo(&meminfo, name)
            .ok_or_else(|| unreadable(Path::new(MEMINFO), &format!("no `{name}` in kB")))
    };
    let loadavg = read(Path::new(LOADAVG))?;
    Ok(Machine {
        threads: cpu_ticks()?.cpus,
        memory_total: field("MemTotal")?,
        memory_available: field("MemAvailable")?,
        load1: parse::load1(&loadavg)
            .ok_or_else(|| unreadable(Path::new(LOADAVG), "no load average"))?,
        busy_threads: 0.0,
        memory_full10: memory_pressure()?,
    })
}

/// The machine's swap, `SwapTotal` and `SwapFree` in bytes. Both are 0 on a machine with no swap.
pub fn swap() -> fastgate_diag::Result<(u64, u64)> {
    let meminfo = read(Path::new(MEMINFO))?;
    let field = |name: &str| {
        parse::meminfo(&meminfo, name)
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
    parse::cpu_stat(&text).ok_or_else(|| unreadable(Path::new(STAT), "no `cpu` line with 8 fields"))
}

pub(crate) fn memory_pressure() -> fastgate_diag::Result<Option<f64>> {
    pressure(Path::new(MEMORY_PSI), "full")
}

/// A pressure reading, or `None` on a kernel built without pressure accounting. A file that is
/// there but cannot be read or understood is an error: the pressure stop would be off unseen.
pub fn pressure(file: &Path, line: &str) -> fastgate_diag::Result<Option<f64>> {
    let text = match crate::bounded_io::text(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unreadable(file, &e.to_string())),
    };
    parse::pressure_avg10(&text, line)
        .map(Some)
        .ok_or_else(|| unreadable(file, &format!("no `{line}` line with `avg10`")))
}

pub(crate) const CGROUP_ROOT: &str = "/sys/fs/cgroup";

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
    usage_with(|name| crate::bounded_io::text(&dir.join(name)).ok())
}

/// The caller holds the cgroup identity. A lost optional sample is discarded.
pub(crate) fn usage_from_pin(group: &rustix::fd::OwnedFd) -> Option<Usage> {
    let group = group.try_clone().ok()?;
    crate::bounded_io::with_deadline(move || {
        Ok(usage_with(|name| {
            crate::bounded_io::retirement_file(&group, name)
                .ok()
                .flatten()
        }))
    })
    .ok()
    .flatten()
}

fn usage_with(read: impl Fn(&str) -> Option<String>) -> Option<Usage> {
    let before = parse::count(&read("memory.current")?)?;
    let inactive = parse::keyed(&read("memory.stat")?, "inactive_file")?;
    let after = parse::count(&read("memory.current")?)?;
    // If memory grew or shrank while reading the cache, keep the larger observation.
    let memory = before.max(after).saturating_sub(inactive);
    let peak = read("memory.peak").and_then(|t| parse::count(&t));
    let cpu_usec = read("cpu.stat").and_then(|t| parse::cpu_usage_usec(&t));
    Some(Usage {
        memory,
        peak,
        cpu_usec,
    })
}

pub(crate) fn cpu_usage(dir: &Path) -> Option<u64> {
    crate::bounded_io::text(&dir.join("cpu.stat"))
        .ok()
        .and_then(|t| parse::cpu_usage_usec(&t))
}

fn read(file: &Path) -> fastgate_diag::Result<String> {
    crate::bounded_io::text(file).map_err(|e| unreadable(file, &e.to_string()))
}

pub(crate) fn unreadable(file: &Path, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::MACHINE_UNREADABLE,
        format!("{} could not be read: {why}", file.display()),
    ))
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
