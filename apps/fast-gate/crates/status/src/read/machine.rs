//! The machine: memory, load, swap and pressure, from `/proc`. The busy threads come from the
//! queue's CPU window, so the machine and each run are measured over the same interval.

use crate::doc::{Machine, Pressure};
use fast_gate_queue::machine;

/// The machine now, with `busy` from the CPU window. A value that cannot be read is `None`, with
/// a note saying why; only a machine whose memory cannot be read is unknown as a whole.
pub fn read(busy: Result<f64, String>) -> Result<Machine, String> {
    let probe = machine::probe().map_err(|d| d.cause.clone())?;
    let mut notes = Vec::new();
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
    let pressure = Pressure {
        cpu_some10: psi(machine::CPU_PSI, "some"),
        memory_some10: psi(machine::MEMORY_PSI, "some"),
        memory_full10: psi(machine::MEMORY_PSI, "full"),
        io_some10: psi(machine::IO_PSI, "some"),
        io_full10: psi(machine::IO_PSI, "full"),
    };
    Ok(Machine {
        threads: probe.threads,
        busy_threads,
        load1: probe.load1,
        memory_total: probe.memory_total,
        memory_available: probe.memory_available,
        swap_total,
        swap_free,
        pressure,
        notes,
    })
}

/// This machine's host name, from the kernel.
pub fn host() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}
