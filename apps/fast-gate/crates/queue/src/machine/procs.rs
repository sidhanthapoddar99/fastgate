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

/// Sends SIGTERM to the process group led by `pid`, when `pid` is still the process that started
/// at `start`. The leader is pinned through a pidfd before its start time is checked, so a process
/// ID reused since the record was written is never signalled. Says whether the group was signalled.
pub fn signal_group(pid: u32, start: u64) -> bool {
    let Some(p) = rustix::process::Pid::from_raw(pid as i32) else {
        return false;
    };
    let Ok(_pinned) = rustix::process::pidfd_open(p, rustix::process::PidfdFlags::empty()) else {
        return false;
    };
    same_process(pid, start)
        && rustix::process::kill_process_group(p, rustix::process::Signal::TERM).is_ok()
}

/// Sends SIGTERM to the process group of this process's own child `pid`, which cannot have been
/// reused, because the child is not reaped yet.
pub fn signal_child_group(pid: u32) {
    if let Some(p) = rustix::process::Pid::from_raw(pid as i32) {
        let _ = rustix::process::kill_process_group(p, rustix::process::Signal::TERM);
    }
}

/// Sends SIGKILL to the process group of this process's own child `pid`, for a group that did not
/// end on SIGTERM.
pub fn kill_child_group(pid: u32) {
    if let Some(p) = rustix::process::Pid::from_raw(pid as i32) {
        let _ = rustix::process::kill_process_group(p, rustix::process::Signal::KILL);
    }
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
    fn a_group_is_signalled_only_while_its_leader_is_the_recorded_process() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .expect("sleep");
        let pid = child.id();
        let start = start_of(pid).expect("start");
        assert!(
            !signal_group(pid, start + 1),
            "a different start time is another process"
        );
        assert!(signal_group(pid, start));
        let status = child.wait().expect("waits");
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(15)
        );
    }
}
