//! Processes: a process's start time, whether it holds a file open, and ending a process group
//! without systemd.

use super::parse;
use std::path::Path;

/// This process's ID and start time, as a record names its holder. A start time that cannot be
/// read is an error, because without it the record could name a later process with its ID.
pub fn this_process() -> fastgate_diag::Result<(u32, u64)> {
    let pid = std::process::id();
    let start = start_of(pid)
        .ok_or_else(|| super::unreadable(Path::new("/proc/self/stat"), "no start time"))?;
    Ok((pid, start))
}

/// Procfs can report ENOENT before opening or ESRCH when a process vanishes during read.
pub(crate) fn vanished(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
        || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

/// A process's start time in clock ticks since boot, or `None` when it is gone.
pub fn start_of(pid: u32) -> Option<u64> {
    let stat = crate::bounded_io::text(Path::new(&format!("/proc/{pid}/stat"))).ok()?;
    parse::start_time(&stat)
}

/// Whether process `pid` is alive and is the one that started at `start`.
pub fn same_process(pid: u32, start: u64) -> bool {
    start_of(pid) == Some(start)
}

pub(crate) fn running(pid: u32, start: u64) -> Result<bool, String> {
    super::group::leader_running(pid, start)
}

/// Whether the process group a run's launcher led, `pid` started at `start`, still has a process.
/// Linux never hands out a process ID that is still a group's ID, so while the group exists its ID
/// is the run's; a leader alive under another start time means the group ended and the ID was
/// reused. A probe that fails is unknown. A `start` of 0 is a start time that could not be read
/// when the group was recorded, so the group's being there is all that can be told.
pub fn group_presence(pid: u32, start: u64) -> crate::store::Presence {
    use crate::store::Presence;
    let Some(p) = rustix::process::Pid::from_raw(pid as i32) else {
        return Presence::Unknown(format!("{pid} is no process ID"));
    };
    match rustix::process::test_kill_process_group(p) {
        Err(rustix::io::Errno::SRCH) => Presence::Absent,
        Err(e) => Presence::Unknown(format!("process group {pid} cannot be probed: {e}")),
        Ok(()) => match super::group::leader_reused(pid, start) {
            Ok(true) => Presence::Absent,
            Ok(false) => Presence::Present,
            Err(why) => Presence::Unknown(why),
        },
    }
}

/// Check a process group for live members. Callers must hold the group's identity across the
/// check. An unreaped group leader keeps its ID reserved even after it exits.
pub fn group_has_live_members(group: u32) -> Result<bool, String> {
    super::group::has_live_members(group)
}

/// A pidfd for process `pid`, which names that process and no other for as long as it is open.
pub fn pin(pid: u32) -> Result<rustix::fd::OwnedFd, String> {
    let p = rustix::process::Pid::from_raw(pid as i32).ok_or(format!("{pid} is no process ID"))?;
    rustix::process::pidfd_open(p, rustix::process::PidfdFlags::empty())
        .map_err(|e| format!("process {pid} cannot be pinned: {e}"))
}

/// Waits up to `wait` for the pinned process to exit, without reaping it, and says whether it has.
pub fn exited_within(
    pidfd: &rustix::fd::OwnedFd,
    wait: std::time::Duration,
) -> Result<bool, String> {
    use rustix::event::{PollFd, PollFlags, Timespec};
    let mut fds = [PollFd::new(pidfd, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: wait.as_secs() as i64,
        tv_nsec: i64::from(wait.subsec_nanos()),
    };
    match rustix::event::poll(&mut fds, Some(&timeout)) {
        Ok(n) => Ok(n > 0),
        Err(rustix::io::Errno::INTR) => Ok(false),
        Err(e) => Err(format!("a pinned process could not be waited for: {e}")),
    }
}

/// Sends SIGTERM to the process `pid` that started at `start`, through a pidfd, so a process ID
/// reused since the record was written is never signalled. `Ok(false)` when it is gone.
pub fn signal_pinned(pid: u32, start: u64) -> Result<bool, String> {
    signal_identity(pid, start, rustix::process::Signal::TERM)
}

pub(crate) fn signal_identity(
    pid: u32,
    start: u64,
    sig: rustix::process::Signal,
) -> Result<bool, String> {
    let p = rustix::process::Pid::from_raw(pid as i32).ok_or(format!("{pid} is no process ID"))?;
    let pinned = match rustix::process::pidfd_open(p, rustix::process::PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(false),
        Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
    };
    if !super::group::leader_running(pid, start)? || start == 0 {
        return Ok(false);
    }
    match rustix::process::pidfd_send_signal(&pinned, sig) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(e) => Err(format!("process {pid} could not be signalled: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_itself() {
        let (pid, start) = this_process().expect("its own start time");
        assert!(same_process(pid, start));
        assert!(!same_process(pid, start + 1));
    }

    #[test]
    fn a_group_recorded_with_no_start_time_is_there_while_it_runs() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .expect("sleep");
        let presence = group_presence(child.id(), 0);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(presence, crate::store::Presence::Present);
    }

    #[test]
    fn a_process_is_signalled_only_while_it_is_the_recorded_one() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let pid = child.id();
        let start = start_of(pid).expect("start");
        assert_eq!(
            signal_pinned(pid, start + 1),
            Ok(false),
            "a different start time is another process"
        );
        assert_eq!(signal_pinned(pid, start), Ok(true));
        let status = child.wait().expect("waits");
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(15)
        );
        assert_eq!(signal_pinned(pid, start), Ok(false), "gone");
    }
}
