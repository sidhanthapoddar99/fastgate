//! The background wait for children adopted from a descendant. A direct child keeps its status
//! for its caller: every spawn registers in `fastgate_base::reaper`, and a sweep waits only for a
//! child that register does not hold.

use fastgate_base::reaper::{OBSERVE_EXIT, WAIT_EXIT, reap_unregistered, retired};
use rustix::fd::AsFd;
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, WaitId, pidfd_open, waitid};
use signal_hook::{SigId, consts::SIGCHLD, low_level};
use std::collections::HashSet;
use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub(crate) const CATCH_UP: Duration = Duration::from_millis(100);
const SWEEP_BUDGET: Duration = Duration::from_millis(25);

/// Holds the SIGCHLD wakeup for the worker. A catch-up interval covers coalesced
/// signals and children skipped by a concurrent kernel child-list traversal.
pub struct Reaper(SigId);

impl Reaper {
    pub fn start() -> Result<Self, String> {
        super::tree::become_subreaper()?;
        Self::listen()
            .map_err(|error| format!("fastgate could not start its adopted child reaper: {error}"))
    }

    fn listen() -> io::Result<Self> {
        let (receive, send) = UnixStream::pair()?;
        receive.set_read_timeout(Some(CATCH_UP))?;
        let guard = Self(low_level::pipe::register(SIGCHLD, send)?);
        std::thread::Builder::new()
            .name("fastgate reaper".into())
            .spawn(move || watch(receive))?;
        Ok(guard)
    }
}

impl Drop for Reaper {
    fn drop(&mut self) {
        // Releasing the handler's socket wakes the receiver and lets its thread end.
        low_level::unregister(self.0);
    }
}

fn watch(mut receive: UnixStream) {
    let mut wake = [0; 256];
    loop {
        let _ = sweep();
        match receive.read(&mut wake) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }
}

/// The children of every thread of this process. The listing supplies candidates only. An empty
/// listing does not prove retirement.
pub(crate) fn candidates() -> io::Result<HashSet<Pid>> {
    let mut candidates = HashSet::new();
    let mut listed = false;
    for task in std::fs::read_dir("/proc/self/task")? {
        let path = task?.path().join("children");
        let children = match std::fs::read_to_string(path) {
            Ok(children) => children,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        listed = true;
        candidates.extend(
            children
                .split_whitespace()
                .filter_map(|raw| Pid::from_raw(raw.parse().ok()?)),
        );
    }
    if !listed {
        // Some kernels omit the per-thread children file. The full scan is
        // still only a source of candidates for a pidfd wait.
        candidates.extend(super::tree::zombie_children());
    }
    Ok(candidates)
}

pub(crate) fn sweep() -> io::Result<()> {
    reap_unregistered(candidates()?, SWEEP_BUDGET, reap)
}

fn reap(pid: Pid) -> io::Result<()> {
    let fd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(Errno::SRCH) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let status = crate::process::writes::reaping(|| waitid(WaitId::PidFd(fd.as_fd()), WAIT_EXIT));
    match status {
        Ok(_) | Err(Errno::CHILD | Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn no_children() -> Result<bool, String> {
    if retired(WaitId::All) {
        return Ok(true);
    }
    sweep().map_err(|error| format!("the subreaper could not drain adopted children: {error}"))?;
    match waitid(WaitId::All, OBSERVE_EXIT) {
        Err(Errno::CHILD) => Ok(true),
        Ok(_) | Err(Errno::INTR) => Ok(false),
        Err(error) => Err(format!(
            "the subreaper could not check for children: {error}"
        )),
    }
}

/// A simultaneous SIGCHLD sweep can hold the direct-child register,
/// so one unsuccessful sweep is inconclusive. Allow one reaper cycle
/// for all charges to reach the launcher. A read error remains fatal.
pub(super) fn drained(mut empty: impl FnMut() -> Result<bool, String>) -> Result<bool, String> {
    let mut result = Ok(false);
    crate::isolation::poll::wait(CATCH_UP, || {
        result = empty();
        !matches!(result, Ok(false))
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_reaper_can_finish_before_the_last_write_sample() {
        let mut seen = false;
        assert_eq!(drained(|| Ok(std::mem::replace(&mut seen, true))), Ok(true));
    }

    #[test]
    fn an_unsettled_or_unreadable_tree_never_allows_a_final_sample() {
        assert_eq!(drained(|| Ok(false)), Ok(false));
        let mut calls = 0;
        let result = drained(|| {
            calls += 1;
            Err("unreadable".to_owned())
        });
        assert_eq!(result, Err("unreadable".to_owned()));
        assert_eq!(calls, 1);
    }
}
