//! Launch a child from a thread whose affinity is limited to the granted CPUs.

use rustix::thread::{CpuSet, sched_getaffinity, sched_setaffinity};
use std::io;
use std::process::{Child, Command};

pub(super) fn spawn(command: &mut Command, cores: usize) -> io::Result<Child> {
    let old = sched_getaffinity(None)?;
    let limited = slice(&old, 0, cores);
    if old == limited {
        return command.spawn();
    }
    sched_setaffinity(None, &limited)?;
    let child = command.spawn();
    if let Err(e) = sched_setaffinity(None, &old) {
        // Never leave a started process running if the launch could not be finished.
        if let Ok(mut child) = child {
            let group = super::group::Group::new(&child);
            let _ = group.shutdown(super::GRACE);
            drop(group);
            let _ = child.wait();
        }
        return Err(e.into());
    }
    child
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
