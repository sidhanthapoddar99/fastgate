//! Launch a child from a thread whose affinity is limited to the granted CPUs.

use super::Failed;
use rustix::thread::{CpuSet, sched_getaffinity, sched_setaffinity};
use std::io;

pub(super) fn within<T>(
    cores: usize,
    run: impl FnOnce() -> Result<T, Failed>,
) -> Result<T, Failed> {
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

pub(crate) fn set_lane(skip: usize, cores: usize) -> io::Result<()> {
    let allowed = sched_getaffinity(None)?;
    let lane = slice(&allowed, skip, cores);
    Ok(sched_setaffinity(None, &lane)?)
}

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
