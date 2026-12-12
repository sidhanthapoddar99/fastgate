//! Limit the calling thread's CPU affinity, so a child it starts inherits only the granted CPUs.
//! Only Linux limits affinity; elsewhere the work runs unchanged.

use crate::process::capture::Failed;
#[cfg(target_os = "linux")]
use rustix::thread::{CpuSet, sched_getaffinity, sched_setaffinity};
use std::io;

/// Runs `run` with this thread limited to its first `cores` allowed CPUs, then restores them.
#[cfg(target_os = "linux")]
pub fn within<T>(cores: usize, run: impl FnOnce() -> Result<T, Failed>) -> Result<T, Failed> {
    let fault = |error| {
        Failed::Start(format!(
            "the tool's core grant could not be applied: {error}"
        ))
    };
    let old = sched_getaffinity(None).map_err(fault)?;
    let limited = slice(&old, 0, cores);
    if old == limited {
        return run();
    }
    sched_setaffinity(None, &limited).map_err(fault)?;
    let result = run();
    sched_setaffinity(None, &old).map_err(fault)?;
    result
}

#[cfg(not(target_os = "linux"))]
pub fn within<T>(_: usize, run: impl FnOnce() -> Result<T, Failed>) -> Result<T, Failed> {
    run()
}

/// Limits this thread to `cores` of its allowed CPUs, after skipping the first `skip`.
#[cfg(target_os = "linux")]
pub fn set_lane(skip: usize, cores: usize) -> io::Result<()> {
    let allowed = sched_getaffinity(None)?;
    let lane = slice(&allowed, skip, cores);
    Ok(sched_setaffinity(None, &lane)?)
}

#[cfg(not(target_os = "linux"))]
pub fn set_lane(_: usize, _: usize) -> io::Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn slice(allowed: &CpuSet, skip: usize, count: usize) -> CpuSet {
    let mut picked = CpuSet::new();
    for core in (0..CpuSet::MAX_CPU)
        .filter(|n| allowed.is_set(*n))
        .skip(skip)
        .take(count)
    {
        picked.set(core);
    }
    picked
}
