//! Processes: a process's start time, whether it holds a file open, and ending a process group
//! without systemd.

use super::parse;
use std::path::Path;

/// This process's ID and start time, as a record names its holder. A start time that cannot be
/// read is an error, because without it the record could name a later process with its ID.
pub fn this_process() -> fast_gate_diag::Result<(u32, u64)> {
    let pid = std::process::id();
    let start = start_of(pid)
        .ok_or_else(|| super::unreadable(Path::new("/proc/self/stat"), "no start time"))?;
    Ok((pid, start))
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
        Ok(()) => match start_of(pid) {
            Some(s) if start != 0 && s != start => Presence::Absent,
            Some(_) => Presence::Present,
            None => match group_members_of(p) {
                Ok(members) if members.is_empty() => Presence::Absent,
                Ok(_) => Presence::Present,
                Err(why) => Presence::Unknown(why),
            },
        },
    }
}

/// Live members of the group led by this launcher, while the leader is still alive.
pub(crate) fn group_members() -> Result<std::collections::BTreeSet<u32>, String> {
    group_members_of(rustix::process::getpgrp())
}

fn group_members_of(
    group: rustix::process::Pid,
) -> Result<std::collections::BTreeSet<u32>, String> {
    use rustix::process::{Pid, getpgid};
    let mut members = std::collections::BTreeSet::new();
    let end = std::time::Instant::now() + crate::bounded_io::READ_TIMEOUT;
    for entry in std::fs::read_dir("/proc").map_err(|e| format!("/proc: {e}"))? {
        if std::time::Instant::now() >= end {
            return Err("process group listing deadline elapsed".into());
        }
        let entry = entry.map_err(|e| format!("/proc: {e}"))?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse().ok())
            .and_then(Pid::from_raw)
        else {
            continue;
        };
        match getpgid(Some(pid)) {
            Ok(pgrp) if pgrp == group => {
                let stat = match crate::bounded_io::text(&entry.path().join("stat")) {
                    Ok(stat) => stat,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(format!("process {pid:?}: {e}")),
                };
                let (_, fields) = stat
                    .rsplit_once(") ")
                    .ok_or("a group member's stat is malformed")?;
                if !fields.starts_with("Z ") && !fields.starts_with("X ") {
                    members.insert(pid.as_raw_nonzero().get() as u32);
                }
            }
            Ok(_) | Err(rustix::io::Errno::SRCH) => {}
            Err(e) => return Err(format!("process {pid:?} cannot be inspected: {e}")),
        }
    }
    Ok(members)
}

/// Signal each current member through a pidfd, rechecking membership after pinning.
pub(crate) fn signal_group_members(sig: rustix::process::Signal) -> Result<(), String> {
    use rustix::process::{Pid, PidfdFlags, getpgid, getpgrp, pidfd_open, pidfd_send_signal};
    let me = std::process::id();
    let group = getpgrp();
    for pid in group_members()?.into_iter().filter(|p| *p != me) {
        let p = Pid::from_raw(pid as i32).ok_or("no process ID")?;
        let fd = match pidfd_open(p, PidfdFlags::empty()) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::SRCH) => continue,
            Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
        };
        match getpgid(Some(p)) {
            Ok(pgrp) if pgrp == group => {}
            Ok(_) | Err(rustix::io::Errno::SRCH) => continue,
            Err(e) => return Err(format!("process {pid} cannot be checked: {e}")),
        }
        match pidfd_send_signal(&fd, sig) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
            Err(e) => return Err(format!("process {pid} cannot be signalled: {e}")),
        }
    }
    Ok(())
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
