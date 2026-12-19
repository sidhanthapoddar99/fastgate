//! Polite cancellation for a Linux native case: sends one `SIGTERM` to the case process group
//! (and any adopted children outside it) and waits by kernel events up to `retirement_grace()`,
//! escalating immediately to hard `SIGKILL` if the parent control channel closes or the grace
//! expires.

use super::{children, drain_pipe};
use nix::errno::Errno;
use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io;
use std::os::fd::BorrowedFd;
use std::os::unix::net::UnixStream;
use std::time::Instant;

/// Sends one `SIGTERM` to the case process group and any adopted children outside that group, then
/// waits by kernel events up to `retirement_grace()` (bounded by `deadline`) for the tree to exit.
pub(super) fn stop_politely(
    pid: Pid,
    pidfd: BorrowedFd<'_>,
    control: BorrowedFd<'_>,
    child_exited: &mut UnixStream,
    deadline: Instant,
) -> io::Result<bool> {
    let grace = crate::process::retirement_grace();
    if grace.is_zero() {
        return Ok(false);
    }
    let stop_deadline = deadline.min(Instant::now() + grace);
    signal_group_term(pid)?;
    signal_adopted_outside_group(pid)?;
    wait_polite_exit(pid, Some(pidfd), control, child_exited, stop_deadline)
}

/// Sends one `SIGTERM` to remaining adopted children after the leader exited, and waits by kernel
/// events up to `retirement_grace()` (bounded by `deadline`).
pub(super) fn stop_adopted_politely(
    pid: Pid,
    control: BorrowedFd<'_>,
    child_exited: &mut UnixStream,
    deadline: Instant,
) -> io::Result<bool> {
    let grace = crate::process::retirement_grace();
    if grace.is_zero() {
        return Ok(false);
    }
    let stop_deadline = deadline.min(Instant::now() + grace);
    for adopted in children(pid)? {
        signal_term(adopted)?;
    }
    wait_polite_exit(pid, None, control, child_exited, stop_deadline)
}

fn wait_polite_exit(
    pid: Pid,
    mut pidfd: Option<BorrowedFd<'_>>,
    control: BorrowedFd<'_>,
    child_exited: &mut UnixStream,
    stop_deadline: Instant,
) -> io::Result<bool> {
    loop {
        drain_pipe(child_exited);
        let others = children(pid)?;
        if pidfd.is_none() && others.is_empty() {
            return Ok(true);
        }
        let remaining = stop_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        let timeout = Timespec::try_from(remaining).map_err(io::Error::other)?;
        match poll_step(&mut pidfd, control, child_exited, &timeout)? {
            Step::Continue => {}
            Step::HardStop => return Ok(false),
        }
    }
}

enum Step {
    Continue,
    HardStop,
}

fn poll_step(
    pidfd: &mut Option<BorrowedFd<'_>>,
    control: BorrowedFd<'_>,
    child_exited: &UnixStream,
    timeout: &Timespec,
) -> io::Result<Step> {
    if let Some(fd) = *pidfd {
        let mut fds = [
            PollFd::new(&fd, PollFlags::IN),
            PollFd::new(child_exited, PollFlags::IN),
            PollFd::new(&control, PollFlags::IN),
        ];
        match poll(&mut fds, Some(timeout)) {
            Ok(0) => Ok(Step::HardStop),
            Ok(_) if !fds[2].revents().is_empty() => Ok(Step::HardStop),
            Ok(_) if fds[0].revents().contains(PollFlags::IN) => {
                *pidfd = None;
                Ok(Step::Continue)
            }
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(Step::Continue),
            Err(error) => Err(error.into()),
        }
    } else {
        let mut fds = [
            PollFd::new(child_exited, PollFlags::IN),
            PollFd::new(&control, PollFlags::IN),
        ];
        match poll(&mut fds, Some(timeout)) {
            Ok(0) => Ok(Step::HardStop),
            Ok(_) if !fds[1].revents().is_empty() => Ok(Step::HardStop),
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(Step::Continue),
            Err(error) => Err(error.into()),
        }
    }
}

fn signal_group_term(pid: Pid) -> io::Result<()> {
    match signal::killpg(pid, Signal::SIGTERM) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn signal_term(pid: Pid) -> io::Result<()> {
    match signal::kill(pid, Signal::SIGTERM) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn signal_adopted_outside_group(leader: Pid) -> io::Result<()> {
    for adopted in children(leader)? {
        let in_group = crate::isolation::group::tree::group_start(adopted.as_raw())
            .ok()
            .flatten()
            .is_some_and(|(group, _)| group == leader.as_raw());
        if !in_group {
            signal_term(adopted)?;
        }
    }
    Ok(())
}
