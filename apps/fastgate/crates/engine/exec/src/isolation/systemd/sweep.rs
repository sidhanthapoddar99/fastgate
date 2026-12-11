//! Ending an orphaned lease slice: the kernel's `cgroup.kill` where the kernel has it, 5.14 and
//! later, else a loop that kills each process of the slice through its pidfd. Both act through a
//! pin of the exact cgroup the manager is proved to have made for the run, so a later slice of
//! the same name is never reached. The pidfd loop signals a process only once its pidfd is open
//! and it is read again inside the slice, so a reused process ID is never signalled.

use super::cgroup;
use super::lease::SliceOwnership;
use super::lease::presence::populated_owned;
use super::members;
use crate::capabilities::Proof;
use crate::isolation::handle::Swept;
use crate::isolation::sweep::{PASS_EVERY, sweep_end};
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, CWD, Mode, OFlags};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::path::Path;
use std::time::Instant;

/// How a slice's processes are killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kill {
    /// One write of `1` to the cgroup's `cgroup.kill`: the kernel kills every process in it and
    /// below it, and any it forks meanwhile.
    CgroupKill,
    /// SIGKILL through each process's pidfd, in passes, until the slice reads empty.
    PidfdLoop,
}

impl Kill {
    /// The way a kernel of release `release`, as `uname -r` prints it, kills a slice:
    /// `cgroup.kill` from 5.14 on, the pidfd loop before it and for a release that cannot be read.
    pub fn for_release(release: &str) -> Self {
        let mut parts = release
            .trim()
            .split(|c: char| !c.is_ascii_digit())
            .map(str::parse::<u32>);
        match (parts.next(), parts.next()) {
            (Some(Ok(major)), Some(Ok(minor))) if (major, minor) >= (5, 14) => Self::CgroupKill,
            _ => Self::PidfdLoop,
        }
    }

    /// The way this host's kernel kills a slice.
    pub fn host() -> Result<Self, String> {
        let path = Path::new("/proc/sys/kernel/osrelease");
        fastgate_base::bounded_io::text(path)
            .map(|release| Self::for_release(&release))
            .map_err(|e| format!("{} could not be read: {e}", path.display()))
    }
}

/// Ends every process of the lease slice at `dir`, which the manager is proved by `ownership` to
/// have made for the run, the way this host's kernel allows.
pub fn slice(dir: &Path, ownership: &SliceOwnership) -> Result<Swept, String> {
    slice_with(dir, ownership, Kill::host()?)
}

/// Ends every process of the lease slice at `dir` with `kill`. A slice with no verified creation
/// record is refused, because its name alone carries no permission to stop it; one that is gone
/// held nothing, because the kernel removes only an empty cgroup.
pub fn slice_with(dir: &Path, ownership: &SliceOwnership, kill: Kill) -> Result<Swept, String> {
    if !matches!(ownership, SliceOwnership::Owned { .. }) {
        return Err(format!(
            "{} has no verified creation record, so it is not swept",
            dir.display()
        ));
    }
    let pin = match ownership.pin_if_present(dir) {
        Ok(Some(pin)) => pin,
        Ok(None) => return Ok(Swept::Gone(Proof::Kernel)),
        Err(e) => return Err(e.to_string()),
    };
    match kill {
        Kill::CgroupKill => write_kill(dir, pin)?,
        Kill::PidfdLoop => pidfd_loop(dir, &pin)?,
    }
    Ok(Swept::Sent)
}

/// Writes `1` to the pinned cgroup's `cgroup.kill`.
fn write_kill(dir: &Path, pin: OwnedFd) -> Result<(), String> {
    let file = dir.join("cgroup.kill");
    fastgate_base::bounded_io::with_deadline(move || {
        let flags = OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let kill = rustix::fs::openat(&pin, "cgroup.kill", flags, Mode::empty())?;
        rustix::io::write(&kill, b"1")?;
        Ok(())
    })
    .map_err(|e| format!("{} could not be written: {e}", file.display()))
}

/// Kills the slice's processes in passes until it reads empty or the sweep's time is up. Each
/// pass first checks that `dir` still names the pinned cgroup, because the processes are listed
/// by its path.
fn pidfd_loop(dir: &Path, pin: &OwnedFd) -> Result<(), String> {
    let end = sweep_end();
    loop {
        if !still_named(dir, pin)? || !populated_owned(dir, pin)? {
            return Ok(());
        }
        for pid in members::members(dir)? {
            kill_member(pid, dir)?;
        }
        if Instant::now() >= end {
            return Ok(());
        }
        std::thread::sleep(PASS_EVERY);
    }
}

/// Sends SIGKILL once to each process of the cgroup `pin` holds, read by its path `dir`, for a
/// kernel without `cgroup.kill`. A process it forks meanwhile, or a child cgroup still being
/// removed, is left for the caller's next pass, which comes soon, so nothing here waits. Every
/// process is tried; the first that could not be killed is the error.
pub(crate) fn kill_members(dir: &Path, pin: &OwnedFd) -> Result<(), String> {
    if !still_named(dir, pin)? {
        return Ok(());
    }
    let mut first = None;
    for pid in members::members_without_waiting(dir)? {
        if let Err(why) = kill_member(pid, dir) {
            first.get_or_insert(why);
        }
    }
    first.map_or(Ok(()), Err)
}

/// Whether `dir` still names the cgroup `pin` holds.
fn still_named(dir: &Path, pin: &OwnedFd) -> Result<bool, String> {
    let held = rustix::fs::fstat(pin).map_err(|e| format!("{}: {e}", dir.display()))?;
    match rustix::fs::statat(CWD, dir, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(now) => Ok((now.st_dev, now.st_ino) == (held.st_dev, held.st_ino)),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

/// Sends SIGKILL to `pid` through its pidfd, once it is read inside `dir` after the pidfd is open.
fn kill_member(pid: u32, dir: &Path) -> Result<(), String> {
    let Some(raw) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return Err(format!("{pid} is no process ID"));
    };
    let pinned = match pidfd_open(raw, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(()),
        Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
    };
    let placed = match cgroup::of_process(pid) {
        Ok(placed) => placed,
        // A process that exited after its pidfd opened leaves nothing to kill.
        Err(_)
            if fastgate_base::process::linux::exited_within(&pinned, std::time::Duration::ZERO)
                == Ok(true) =>
        {
            return Ok(());
        }
        Err(why) => return Err(why),
    };
    if !placed.starts_with(dir) {
        return Ok(());
    }
    match pidfd_send_signal(&pinned, Signal::KILL) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(e) => Err(format!("process {pid} could not be killed: {e}")),
    }
}

#[cfg(test)]
mod tests;
