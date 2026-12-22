//! The register of direct children. A process that is a child subreaper adopts every process its
//! children leave behind, and a background reaper waits for those. A direct child keeps its status
//! for its caller, so every spawn in the process registers here, and the reaper waits only for a
//! child this register does not hold. The setting is process-wide, so there is one register.

use crate::sync::lock;
use rustix::fd::{AsFd, OwnedFd};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, WaitId, WaitIdOptions, pidfd_open, waitid};
use std::collections::HashMap;
use std::io;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Wait for an exited child without blocking.
pub const WAIT_EXIT: WaitIdOptions = WaitIdOptions::EXITED.union(WaitIdOptions::NOHANG);
/// See an exited child without consuming its status.
pub const OBSERVE_EXIT: WaitIdOptions = WAIT_EXIT.union(WaitIdOptions::NOWAIT);

// Spawn and registration share the reaper's lock. Once a caller has reaped its child,
// the old pidfd no longer refers to a waitable child even if that number is reused.
static DIRECT: LazyLock<Mutex<HashMap<Pid, Option<OwnedFd>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    spawn_with(|| command.spawn())
}

/// Start a child with `start` and register it before the reaper can see it.
pub fn spawn_with(start: impl FnOnce() -> io::Result<Child>) -> io::Result<Child> {
    let mut direct = lock(&DIRECT);
    if direct.len() >= 64 {
        prune(&mut direct);
    }
    let child = start()?;
    let pid = Pid::from_child(&child);
    // Even without another descriptor, keep the PID protected until the kernel says it
    // is no longer a child or its next registered spawn replaces this entry.
    direct.insert(pid, pidfd_open(pid, PidfdFlags::empty()).ok());
    Ok(child)
}

/// The registered children. One that ended can still be among them until the next prune.
pub(crate) fn registered() -> Vec<Pid> {
    lock(&DIRECT).keys().copied().collect()
}

/// Capture both streams of a helper while leaving its status with the caller.
pub fn output(command: &mut Command) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn(command)?.wait_with_output()
}

/// Under the register's lock, call `reap` for each candidate that no registered spawn owns, until
/// `budget` runs out. When a spawn holds the lock, nothing is reaped and the call returns at once,
/// because the next sweep catches up.
pub fn reap_unregistered(
    candidates: impl IntoIterator<Item = Pid>,
    budget: Duration,
    mut reap: impl FnMut(Pid) -> io::Result<()>,
) -> io::Result<()> {
    let Ok(mut direct) = DIRECT.try_lock() else {
        return Ok(());
    };
    let end = Instant::now() + budget;
    prune(&mut direct);
    for pid in candidates {
        if Instant::now() >= end {
            break;
        }
        if !direct.contains_key(&pid) {
            reap(pid)?;
        }
    }
    Ok(())
}

fn prune(direct: &mut HashMap<Pid, Option<OwnedFd>>) {
    direct.retain(|pid, fd| {
        !retired(
            fd.as_ref()
                .map_or(WaitId::Pid(*pid), |fd| WaitId::PidFd(fd.as_fd())),
        )
    });
}

/// Whether the kernel says `id` names no child of this process.
pub fn retired(id: WaitId<'_>) -> bool {
    matches!(waitid(id, OBSERVE_EXIT), Err(Errno::CHILD))
}
