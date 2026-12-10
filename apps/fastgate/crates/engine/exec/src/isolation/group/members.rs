//! The members of a launcher's own process tree, when no systemd slice holds it. The live launcher
//! acts as a subreaper, so an orphan that starts a new session returns to the launcher.

use fastgate_base::proc;
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::time::Instant;

pub fn leader_running(pid: u32, start: u64) -> Result<bool, String> {
    task_of(pid).map(|task| task.is_some_and(|t| !t.zombie && (start == 0 || t.started == start)))
}

/// Identifies a descendant by its live ancestor, even when it has a different group: whether this
/// process descends from the group leader `group` names by its ID and start time.
pub fn within(group: Option<(u32, u64)>) -> Result<bool, String> {
    let Some((leader, started)) = group else {
        return Ok(false);
    };
    let mut pid = std::process::id();
    while let Some(task) = task_of(pid)? {
        if pid == leader {
            return Ok(!task.zombie && task.started == started);
        }
        if task.parent < 2 {
            break;
        }
        pid = task.parent;
    }
    Ok(false)
}

pub fn leader_reused(pid: u32, start: u64) -> Result<bool, String> {
    task_of(pid).map(|task| start != 0 && task.is_some_and(|t| t.started != start))
}

pub fn members(direct: u32) -> Result<BTreeMap<u32, u64>, String> {
    let me = std::process::id();
    let processes = processes()?;
    let mut out = BTreeMap::new();
    for (&pid, task) in &processes {
        if pid == me || !descends_from(task, me, &processes) {
            continue;
        }
        if task.zombie {
            if task.parent == me && pid != direct {
                reap_adopted(pid);
            }
        } else {
            out.insert(pid, task.started);
        }
    }
    Ok(out)
}

/// The live processes below this one, zombies left out, with nothing reaped, so a direct child
/// keeps its exit status for its caller.
pub fn descendants() -> Result<std::collections::BTreeSet<u32>, String> {
    let me = std::process::id();
    let processes = processes()?;
    Ok(processes
        .iter()
        .filter(|&(&pid, task)| pid != me && !task.zombie && descends_from(task, me, &processes))
        .map(|(&pid, _)| pid)
        .collect())
}

/// Whether process `pid`, or one of its ancestors read through each one's start, runs in process
/// group `group`: what a group unit holds, the processes that run in its group and the trees they
/// start, even those that left it for a group of their own.
pub fn in_group_tree(mut pid: u32, group: u32) -> Result<bool, String> {
    let mut birth = u64::MAX;
    let mut seen = std::collections::BTreeSet::new();
    while seen.insert(pid)
        && let Some(task) = task_of(pid)?
    {
        if task.started > birth {
            break;
        }
        if task.group == group as i32 {
            return Ok(true);
        }
        if task.parent < 2 {
            break;
        }
        birth = task.started;
        pid = task.parent;
    }
    Ok(false)
}

/// Whether the process group a launcher leads, named by its leader's ID and start, still holds a
/// process: a group probe, then the leader's start, because a leader alive under another start
/// means the group ended and its ID was reused. A start of 0 could not be read when the group was
/// named, so the group's being there is all that can be told. A probe that fails is unknown.
pub fn presence(pid: u32, start: u64) -> crate::isolation::handle::Presence {
    use crate::isolation::handle::Presence;
    let Some(p) = Pid::from_raw(pid as i32) else {
        return Presence::Unknown(format!("{pid} is no process ID"));
    };
    match rustix::process::test_kill_process_group(p) {
        Err(rustix::io::Errno::SRCH) => Presence::Absent,
        Err(e) => Presence::Unknown(format!("process group {pid} cannot be probed: {e}")),
        Ok(()) => match leader_reused(pid, start) {
            Ok(true) => Presence::Absent,
            Ok(false) => Presence::Present,
            Err(why) => Presence::Unknown(why),
        },
    }
}

/// A group containing only zombies has stopped working. A zombie thread leader may still
/// have other threads, so only a single-threaded zombie can be ignored.
pub fn has_live_members(group: u32) -> Result<bool, String> {
    Ok(processes()?
        .values()
        .any(|task| task.group == group as i32 && (!task.zombie || task.threads > 1)))
}

fn descends_from(task: &Task, root: u32, tasks: &BTreeMap<u32, Task>) -> bool {
    let mut task = *task;
    for _ in 0..tasks.len() {
        if task.parent == root {
            return true;
        }
        let Some(parent) = tasks.get(&task.parent) else {
            return false;
        };
        if parent.started > task.started {
            return false;
        }
        task = *parent;
    }
    false
}

fn reap_adopted(pid: u32) {
    if let Some(pid) = Pid::from_raw(pid as i32) {
        let _ = rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG);
    }
}

pub fn signal(direct: u32, sig: Signal) -> Result<(), String> {
    signal_descendants(members(direct)?.into_keys(), sig)
}

/// A process list supplies candidates only. Read ancestry after opening the pidfd, so even
/// a list from a replacement cgroup cannot authorize a signal to someone else's process.
pub fn signal_descendants(
    candidates: impl IntoIterator<Item = u32>,
    sig: Signal,
) -> Result<(), String> {
    let me = std::process::id();
    for pid in candidates.into_iter().filter(|&pid| pid != me) {
        let p = Pid::from_raw(pid as i32).ok_or("no process ID")?;
        let fd = match pidfd_open(p, PidfdFlags::empty()) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::SRCH) => continue,
            Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
        };
        if !has_ancestor(pid, me)? {
            continue;
        }
        match pidfd_send_signal(&fd, sig) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
            Err(e) => return Err(format!("process {pid} cannot be signalled: {e}")),
        }
    }
    Ok(())
}

fn has_ancestor(mut pid: u32, root: u32) -> Result<bool, String> {
    let mut birth = u64::MAX;
    let mut seen = std::collections::BTreeSet::new();
    while seen.insert(pid)
        && let Some(task) = task_of(pid)?
    {
        if task.started > birth || task.parent < 2 {
            break;
        }
        if task.parent == root {
            return Ok(true);
        }
        birth = task.started;
        pid = task.parent;
    }
    Ok(false)
}

/// A live acknowledged command can still anchor its group after its launcher dies. If the
/// anchor is lost, do not signal a numeric group ID that may have been reused.
pub fn anchor_alive(group: u32, anchor: (u32, u64)) -> Result<bool, String> {
    let (pid, start) = anchor;
    task_of(pid)
        .map(|t| t.is_some_and(|t| !t.zombie && t.group == group as i32 && t.started == start))
}

/// Ends the process group that a launcher, `leader` started at `start`, led until it died, from a
/// process outside the group. Linux never hands out a process ID that is still a group's ID, so
/// while the group exists its ID is the run's; each pass reads the group's presence and the
/// leader's death again first. A member is killed through its pidfd, once it is read again in
/// the group, alive, and born no earlier than its leader, so a reused process ID is never
/// signalled. A process that left the group for a session of its own is not reached.
pub fn sweep(leader: u32, start: u64) -> Result<crate::isolation::handle::Swept, String> {
    use crate::isolation::handle::{Presence, Swept};
    use crate::isolation::sweep::{PASS_EVERY, SWEEP_FOR};
    if start == 0 {
        return Err(format!(
            "process group {leader} was named with no start time"
        ));
    }
    let end = Instant::now() + SWEEP_FOR;
    let mut sent = false;
    loop {
        match presence(leader, start) {
            Presence::Absent if sent => return Ok(Swept::Sent),
            Presence::Absent => return Ok(Swept::Gone(crate::capabilities::Proof::Observed)),
            Presence::Unknown(why) => return Err(why),
            Presence::Present | Presence::Retiring => {}
        }
        if leader_running(leader, start)? {
            return Err(format!("the leader of process group {leader} still runs"));
        }
        let live: Vec<u32> = processes()?
            .into_iter()
            .filter(|(_, task)| task.group == leader as i32 && !task.zombie)
            .map(|(pid, _)| pid)
            .collect();
        if live.is_empty() {
            // Only exited members are left, which their reaper collects.
            return Ok(Swept::Sent);
        }
        for pid in live {
            kill_in_group(pid, leader, start)?;
        }
        sent = true;
        if Instant::now() >= end {
            return Ok(Swept::Sent);
        }
        std::thread::sleep(PASS_EVERY);
    }
}

/// Sends SIGKILL to `pid` through its pidfd, once it is read again as a live member of process
/// group `group` born no earlier than its leader's `start`.
fn kill_in_group(pid: u32, group: u32, start: u64) -> Result<(), String> {
    let p = Pid::from_raw(pid as i32).ok_or("no process ID")?;
    let fd = match pidfd_open(p, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(()),
        Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
    };
    match task_of(pid)? {
        Some(task) if !task.zombie && task.group == group as i32 && task.started >= start => {
            match pidfd_send_signal(&fd, Signal::KILL) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
                Err(e) => Err(format!("process {pid} could not be killed: {e}")),
            }
        }
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Copy)]
struct Task {
    parent: u32,
    group: i32,
    started: u64,
    zombie: bool,
    threads: u32,
}

fn processes() -> Result<BTreeMap<u32, Task>, String> {
    fastgate_base::bounded_io::with_deadline(|| processes_now().map_err(io::Error::other))
        .map_err(|e| format!("process group listing could not finish: {e}"))
}

fn processes_now() -> Result<BTreeMap<u32, Task>, String> {
    let mut out = BTreeMap::new();
    let end = Instant::now() + fastgate_base::bounded_io::READ_TIMEOUT;
    for entry in std::fs::read_dir("/proc").map_err(|e| format!("/proc: {e}"))? {
        if Instant::now() >= end {
            return Err("process group listing deadline elapsed".into());
        }
        let entry = entry.map_err(|e| format!("/proc: {e}"))?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(task) = task_with(pid, fastgate_base::bounded_io::text_now)? {
            out.insert(pid, task);
        }
    }
    Ok(out)
}

fn task_of(pid: u32) -> Result<Option<Task>, String> {
    task_with(pid, fastgate_base::bounded_io::text)
}

fn task_with(
    pid: u32,
    read: impl FnOnce(&Path) -> io::Result<String>,
) -> Result<Option<Task>, String> {
    let Some(stat) = fastgate_base::process::linux::stat_text(pid, read)? else {
        return Ok(None);
    };
    let path = proc::stat_path(pid);
    let parse = || {
        let fields = proc::Stat::parse(&stat)?;
        Some(Task {
            zombie: matches!(fields.state()?, "Z" | "X"),
            parent: fields.parent()?,
            group: fields.group()?,
            threads: fields.threads()?,
            started: fields.start_time()?,
        })
    };
    parse()
        .map(Some)
        .ok_or_else(|| format!("{}: malformed process identity", path.display()))
}

#[cfg(test)]
mod sweep_tests;
