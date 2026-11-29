//! The machine's live state: its threads, its memory, what is free now, its load and pressure,
//! and the cgroup limits above a process. Linux only: elsewhere the probe is an error, never a guess.

mod parse;
pub mod procs;

pub use parse::{CpuTicks, start_time};

use fast_gate_diag::{Diagnostic, codes::queue as code};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// What the probe read. Every process on the machine reads the same host files, so they all plan
/// from the same numbers; a cgroup limit on one process is that process's own [`cgroup_room`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Machine {
    /// The threads this process may run on, which honours CPU affinity and a cgroup CPU quota.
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
    /// `some avg10` of CPU pressure, as a percentage, when the kernel reports pressure.
    pub cpu_some10: Option<f64>,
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
            cpu_some10: None,
            memory_full10: None,
        }
    }
}

const MEMINFO: &str = "/proc/meminfo";
const LOADAVG: &str = "/proc/loadavg";

/// Reads the machine's state now.
pub fn probe() -> fast_gate_diag::Result<Machine> {
    let meminfo = read(Path::new(MEMINFO))?;
    let field = |name: &str| {
        parse::meminfo(&meminfo, name)
            .ok_or_else(|| unreadable(Path::new(MEMINFO), &format!("no `{name}` in kB")))
    };
    let loadavg = read(Path::new(LOADAVG))?;
    let threads = std::thread::available_parallelism()
        .map_err(|e| unreadable(Path::new("/proc/self/status"), &e.to_string()))?;
    Ok(Machine {
        threads: u32::try_from(threads.get()).unwrap_or(u32::MAX),
        memory_total: field("MemTotal")?,
        memory_available: field("MemAvailable")?,
        load1: parse::load1(&loadavg)
            .ok_or_else(|| unreadable(Path::new(LOADAVG), "no load average"))?,
        busy_threads: 0.0,
        cpu_some10: pressure("/proc/pressure/cpu", "some"),
        memory_full10: pressure("/proc/pressure/memory", "full"),
    })
}

const STAT: &str = "/proc/stat";

/// The machine's CPU time so far, from `/proc/stat`.
pub fn cpu_ticks() -> fast_gate_diag::Result<CpuTicks> {
    let text = read(Path::new(STAT))?;
    parse::cpu_stat(&text).ok_or_else(|| unreadable(Path::new(STAT), "no `cpu` line with 8 fields"))
}

/// A pressure reading, or `None` on a kernel built without pressure accounting.
fn pressure(file: &str, line: &str) -> Option<f64> {
    let text = std::fs::read_to_string(file).ok()?;
    parse::pressure_avg10(&text, line)
}

/// The memory the cgroups above this process leave room for: the smallest of each ancestor's
/// `memory.max` minus its `memory.current`. `None` when no ancestor sets a limit.
pub fn cgroup_room() -> fast_gate_diag::Result<Option<u64>> {
    let file = Path::new("/proc/self/cgroup");
    let text = read(file)?;
    let rel = parse::cgroup_path(&text).ok_or_else(|| unreadable(file, "no cgroup v2 line"))?;
    let mut room: Option<u64> = None;
    let mut dir = cgroup_dir(rel);
    loop {
        if let Some(r) = limit_room(&dir)? {
            room = Some(room.map_or(r, |old| old.min(r)));
        }
        if dir == Path::new(CGROUP_ROOT) || !dir.pop() {
            return Ok(room);
        }
    }
}

const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// The cgroup folder this process runs in, or `None` without cgroup v2.
pub fn own_cgroup() -> Option<PathBuf> {
    let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    parse::cgroup_path(&text).map(cgroup_dir)
}

/// The folder of a cgroup path such as `/user.slice/x.scope`.
pub fn cgroup_dir(rel: &str) -> PathBuf {
    Path::new(CGROUP_ROOT).join(rel.trim_start_matches('/'))
}

/// `memory.max - memory.current` in `dir`, or `None` when it sets no limit or has no memory files.
fn limit_room(dir: &Path) -> fast_gate_diag::Result<Option<u64>> {
    let max_file = dir.join("memory.max");
    let Ok(text) = std::fs::read_to_string(&max_file) else {
        return Ok(None);
    };
    let Some(max) = parse::limit(&text).ok_or_else(|| unreadable(&max_file, "not a limit"))? else {
        return Ok(None);
    };
    let current = read_count(&dir.join("memory.current"))?;
    Ok(Some(max.saturating_sub(current)))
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
    let current = parse::count(&std::fs::read_to_string(dir.join("memory.current")).ok()?)?;
    let inactive = std::fs::read_to_string(dir.join("memory.stat"))
        .ok()
        .and_then(|t| parse::keyed(&t, "inactive_file"))
        .unwrap_or(0);
    let memory = current.saturating_sub(inactive);
    let peak = std::fs::read_to_string(dir.join("memory.peak"))
        .ok()
        .and_then(|t| parse::count(&t));
    let cpu_usec = std::fs::read_to_string(dir.join("cpu.stat"))
        .ok()
        .and_then(|t| parse::cpu_usage_usec(&t));
    Some(Usage {
        memory,
        peak,
        cpu_usec,
    })
}

fn read_count(file: &Path) -> fast_gate_diag::Result<u64> {
    parse::count(&read(file)?).ok_or_else(|| unreadable(file, "not a byte count"))
}

fn read(file: &Path) -> fast_gate_diag::Result<String> {
    std::fs::read_to_string(file).map_err(|e| unreadable(file, &e.to_string()))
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
    fn this_machine_probes() {
        let m = probe().expect("the probe reads /proc");
        assert!(m.threads >= 1);
        assert!(m.memory_total >= m.memory_available);
        assert!(m.memory_available > 0);
        cgroup_room().expect("the cgroup chain reads");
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
