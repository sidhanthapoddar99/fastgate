//! Process-group fallback. The live launcher acts as a subreaper, so an orphan that starts a
//! new session returns to the launcher.

use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

mod witness;
pub(crate) use witness::{GroupWitness, anchors};

pub(crate) fn witness_dir(ack: &Path) -> PathBuf {
    ack.with_extension("members")
}

pub(crate) fn leader_running(pid: u32, start: u64) -> Result<bool, String> {
    task_of(pid).map(|task| task.is_some_and(|t| !t.zombie && (start == 0 || t.started == start)))
}

/// Identifies a descendant by its live ancestor, even when it has a different group.
pub(crate) fn within(record: &crate::store::LaunchRecord) -> Result<bool, String> {
    let Some((leader, started)) = record.group else {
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

pub(crate) fn leader_reused(pid: u32, start: u64) -> Result<bool, String> {
    task_of(pid).map(|task| start != 0 && task.is_some_and(|t| t.started != start))
}

pub(crate) fn members(direct: u32) -> Result<BTreeMap<u32, u64>, String> {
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

/// A group containing only zombies has stopped working. A zombie thread leader may still
/// have other threads, so only a single-threaded zombie can be ignored.
pub(crate) fn has_live_members(group: u32) -> Result<bool, String> {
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

pub(crate) fn signal(direct: u32, sig: Signal) -> Result<(), String> {
    signal_descendants(members(direct)?.into_keys(), sig)
}

/// A process list supplies candidates only. Read ancestry after opening the pidfd, so even
/// a list from a replacement cgroup cannot authorize a signal to someone else's process.
pub(crate) fn signal_descendants(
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
pub(crate) fn anchor_alive(group: u32, anchor: (u32, u64)) -> Result<bool, String> {
    let (pid, start) = anchor;
    task_of(pid)
        .map(|t| t.is_some_and(|t| !t.zombie && t.group == group as i32 && t.started == start))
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
    crate::bounded_io::with_deadline(|| processes_now().map_err(io::Error::other))
        .map_err(|e| format!("process group listing could not finish: {e}"))
}

fn processes_now() -> Result<BTreeMap<u32, Task>, String> {
    let mut out = BTreeMap::new();
    let end = Instant::now() + crate::bounded_io::READ_TIMEOUT;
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
        if let Some(task) = task_with(pid, crate::bounded_io::text_now)? {
            out.insert(pid, task);
        }
    }
    Ok(out)
}

fn task_of(pid: u32) -> Result<Option<Task>, String> {
    task_with(pid, crate::bounded_io::text)
}

fn task_with(
    pid: u32,
    read: impl FnOnce(&Path) -> io::Result<String>,
) -> Result<Option<Task>, String> {
    let path = PathBuf::from(format!("/proc/{pid}/stat"));
    let stat = match read(&path) {
        Ok(stat) => stat,
        Err(e) if super::procs::vanished(&e) => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let parse = || {
        let (_, fields) = stat.rsplit_once(") ")?;
        let mut fields = fields.split_whitespace();
        Some(Task {
            zombie: matches!(fields.next()?, "Z" | "X"),
            parent: fields.next()?.parse().ok()?,
            group: fields.next()?.parse().ok()?,
            // Fields 6-19 precede the thread count. The start time follows field 21.
            threads: fields.nth(14)?.parse().ok()?,
            started: fields.nth(1)?.parse().ok()?,
        })
    };
    parse()
        .map(Some)
        .ok_or_else(|| format!("{}: malformed process identity", path.display()))
}
