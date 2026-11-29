//! Processes: a process's start time, whether it holds a file open, and ending a process group
//! without systemd.

use super::parse;
use std::path::Path;

/// This process's ID and start time, as a record names its holder.
pub fn this_process() -> (u32, u64) {
    let pid = std::process::id();
    (pid, start_of(pid).unwrap_or(0))
}

/// A process's start time in clock ticks since boot, or `None` when it is gone.
pub fn start_of(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse::start_time(&stat)
}

/// Whether process `pid` is alive and is the one that started at `start`.
pub fn same_process(pid: u32, start: u64) -> bool {
    start_of(pid) == Some(start)
}

/// Whether the process group a run's launcher led, `pid` started at `start`, still has a process.
/// Linux never hands out a process ID that is still a group's ID, so while the group exists its ID
/// is the run's; a leader alive under another start time means the group ended and the ID was
/// reused. A probe that fails is unknown.
pub fn group_presence(pid: u32, start: u64) -> crate::store::Presence {
    use crate::store::Presence;
    let Some(p) = rustix::process::Pid::from_raw(pid as i32) else {
        return Presence::Unknown(format!("{pid} is no process ID"));
    };
    match rustix::process::test_kill_process_group(p) {
        Err(rustix::io::Errno::SRCH) => Presence::Absent,
        Err(e) => Presence::Unknown(format!("process group {pid} cannot be probed: {e}")),
        Ok(()) => match start_of(pid) {
            Some(s) if s != start => Presence::Absent,
            _ => Presence::Present,
        },
    }
}

/// A pidfd for process `pid`, which names that process and no other for as long as it is open.
pub fn pin(pid: u32) -> Result<rustix::fd::OwnedFd, String> {
    let p = rustix::process::Pid::from_raw(pid as i32).ok_or(format!("{pid} is no process ID"))?;
    rustix::process::pidfd_open(p, rustix::process::PidfdFlags::empty())
        .map_err(|e| format!("process {pid} cannot be pinned: {e}"))
}

/// Waits up to `wait` for the pinned process to exit, without reaping it, and says whether it has.
pub fn exited_within(pidfd: &rustix::fd::OwnedFd, wait: std::time::Duration) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec};
    let mut fds = [PollFd::new(pidfd, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: wait.as_secs() as i64,
        tv_nsec: i64::from(wait.subsec_nanos()),
    };
    matches!(rustix::event::poll(&mut fds, Some(&timeout)), Ok(n) if n > 0)
}

/// Sends SIGTERM to the process `pid` that started at `start`, through a pidfd, so a process ID
/// reused since the record was written is never signalled. `Ok(false)` when it is gone.
pub fn signal_pinned(pid: u32, start: u64) -> Result<bool, String> {
    let pinned = match pin(pid) {
        Ok(fd) => fd,
        Err(_) if start_of(pid).is_none() => return Ok(false),
        Err(why) => return Err(why),
    };
    // Read through the pin: while the pidfd's process lives, the ID is its own.
    if !same_process(pid, start) {
        return Ok(false);
    }
    match rustix::process::pidfd_send_signal(&pinned, rustix::process::Signal::TERM) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(e) => Err(format!("process {pid} could not be signalled: {e}")),
    }
}

/// Whether process `pid` has `file` open.
pub fn has_open(pid: u32, file: &Path) -> bool {
    file.canonicalize().is_ok_and(|f| holds(pid, &f))
}

fn holds(pid: u32, file: &Path) -> bool {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    fds.filter_map(Result::ok)
        .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|target| target == file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_itself_and_holds_its_own_open_file() {
        let (pid, start) = this_process();
        assert!(same_process(pid, start));
        assert!(!same_process(pid, start + 1));
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("held");
        let file = std::fs::File::create(&path).expect("create");
        assert!(has_open(pid, &path));
        drop(file);
        assert!(!has_open(pid, &path));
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
