//! The machine: memory, load, swap and pressure, from `/proc`. The busy threads come from the
//! queue's CPU window, so the machine and each run are measured over the same interval.

use crate::doc::{Machine, Pressure};
use fastgate_queue::machine;

/// The machine now, with `busy` from the CPU window. A value that cannot be read is `None`, with
/// a note saying why; only a machine whose memory cannot be read is unknown as a whole.
pub(crate) fn read(
    busy: Result<f64, String>,
    mut ram_cache: Option<fastgate_queue::builds::Usage>,
    ram: Option<&fastgate_workspace::config::global::RamSection>,
) -> Result<Machine, String> {
    let probe = machine::probe().map_err(|d| d.cause.clone())?;
    let mut notes = Vec::new();
    if let (Some(usage), Some(ram)) = (&mut ram_cache, ram) {
        usage.effective_bytes = ram
            .budget_bytes(|| Ok(probe.memory_total))
            .inspect_err(|e| notes.push(e.cause.clone()))
            .ok()
            .map(Option::unwrap_or_default);
    }
    let busy_threads = busy
        .inspect_err(|why| notes.push(format!("CPU busy: {why}")))
        .ok();
    let (swap_total, swap_free) = match machine::swap() {
        Ok((total, free)) => (Some(total), Some(free)),
        Err(d) => {
            notes.push(format!("swap: {}", d.cause));
            (None, None)
        }
    };
    let pressure = read_pressure(&mut notes);
    #[cfg(windows)]
    notes.push("no Unix load average on Windows".to_owned());
    Ok(Machine {
        threads: probe.threads,
        busy_threads,
        load1: probe.load1,
        ram_cache,
        memory_total: probe.memory_total,
        memory_available: probe.memory_available,
        swap_total,
        swap_free,
        pressure,
        notes,
    })
}

/// This machine's host name, from the kernel.
#[cfg(target_os = "linux")]
pub(crate) fn host() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

#[cfg(target_os = "linux")]
fn read_pressure(notes: &mut Vec<String>) -> Pressure {
    let mut psi = |file: &str, line: &str| match machine::pressure(std::path::Path::new(file), line)
    {
        Ok(Some(value)) => Some(value),
        Ok(None) => {
            let note = "pressure: the kernel keeps no pressure accounting".to_owned();
            if !notes.contains(&note) {
                notes.push(note);
            }
            None
        }
        Err(d) => {
            notes.push(format!("pressure: {}", d.cause));
            None
        }
    };
    Pressure {
        cpu_some10: psi(machine::CPU_PSI, "some"),
        memory_some10: psi(machine::MEMORY_PSI, "some"),
        memory_full10: psi(machine::MEMORY_PSI, "full"),
        io_some10: psi(machine::IO_PSI, "some"),
        io_full10: psi(machine::IO_PSI, "full"),
    }
}

#[cfg(not(target_os = "linux"))]
fn read_pressure(notes: &mut Vec<String>) -> Pressure {
    notes.push("pressure: Linux PSI counters are unavailable on this platform".into());
    Pressure::default()
}

/// The operating system by its own name where it says one, then the processor kind:
/// `Ubuntu 24.04.1 LTS · x86_64`, or `macos · aarch64`.
pub fn system() -> Option<String> {
    let arch = std::env::consts::ARCH;
    let name = release_name().unwrap_or_else(|| std::env::consts::OS.to_owned());
    Some(format!("{name} · {arch}"))
}

/// `PRETTY_NAME` of `/etc/os-release`, the name the distribution gives itself.
#[cfg(target_os = "linux")]
fn release_name() -> Option<String> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?;
    let name = line.trim().trim_matches('"').trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(not(target_os = "linux"))]
fn release_name() -> Option<String> {
    None
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn host() -> Option<String> {
    machine::host()
}
