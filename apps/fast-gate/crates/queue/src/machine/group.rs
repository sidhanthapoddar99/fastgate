//! Process-group fallback. The live launcher acts as a subreaper, so an orphan that starts a
//! new session returns to the launcher. Explicitly shared processes receive a separate group
//! marker before exec and survive the launch that created them.

use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(crate) const SHARED_MARKERS: &str = "_FASTGATE_SHARED_MARKERS";
pub(crate) const SHARED_ARGV0: &str = "fastgate-shared-handoff";

const SUPERVISOR_TAG: &std::ffi::CStr = c"fastgate-watch";

pub(crate) fn tag_supervisor() -> io::Result<()> {
    rustix::thread::set_name(SUPERVISOR_TAG).map_err(Into::into)
}

/// The runtime ledger may be removed at logout, but the fallback launcher can survive.
pub(crate) fn live_supervisor() -> Result<bool, String> {
    use std::os::unix::fs::MetadataExt;
    let uid = rustix::process::geteuid().as_raw();
    crate::bounded_io::with_deadline(move || {
        for entry in std::fs::read_dir("/proc")? {
            let entry = entry?;
            if !entry
                .file_name()
                .as_encoded_bytes()
                .iter()
                .all(u8::is_ascii_digit)
            {
                continue;
            }
            let tag = entry.path().join("comm");
            let result = (|| {
                if tag.metadata()?.uid() != uid {
                    return Ok(false);
                }
                let mut text = [0_u8; 16];
                let size = std::fs::File::open(&tag)?.read(&mut text)?;
                Ok(text[..size].strip_suffix(b"\n") == Some(SUPERVISOR_TAG.to_bytes()))
            })();
            match result {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(e) if super::procs::vanished(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    })
    .map_err(|e| format!("fallback launchers could not be observed: {e}"))
}

pub(crate) fn markers(ack: &Path) -> PathBuf {
    ack.with_extension("shared")
}

pub(crate) fn leader_running(pid: u32, start: u64) -> Result<bool, String> {
    task_of(pid).map(|task| task.is_some_and(|t| !t.zombie && (start == 0 || t.started == start)))
}

pub(crate) fn members_of(group: Pid) -> Result<Vec<u32>, String> {
    Ok(processes()?
        .into_iter()
        .filter(|(_, task)| !task.zombie && task.group == group.as_raw_nonzero().get())
        .map(|(pid, _)| pid)
        .collect())
}

pub(crate) fn members(markers: &Path, direct: u32) -> Result<BTreeMap<u32, u64>, String> {
    let me = std::process::id();
    let group = rustix::process::getpgrp().as_raw_nonzero().get();
    let processes = processes()?;
    let mut out = BTreeMap::new();
    for (&pid, task) in &processes {
        if pid == me || (task.group != group && task.parent != me) {
            continue;
        }
        if task.zombie {
            if task.parent == me && pid != direct {
                reap_adopted(pid);
            }
        } else if !shared(pid, task, markers, &processes)? {
            out.insert(pid, task.started);
        }
    }
    Ok(out)
}

fn reap_adopted(pid: u32) {
    if let Some(pid) = Pid::from_raw(pid as i32) {
        let _ = rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG);
    }
}

pub(crate) fn signal(markers: &Path, direct: u32, sig: Signal) -> Result<(), String> {
    for (pid, started) in members(markers, direct)? {
        let p = Pid::from_raw(pid as i32).ok_or("no process ID")?;
        let fd = match pidfd_open(p, PidfdFlags::empty()) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::SRCH) => continue,
            Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
        };
        let Some(task) = task_of(pid)? else { continue };
        if task.started != started || shared(pid, &task, markers, &BTreeMap::new())? {
            continue;
        }
        match pidfd_send_signal(&fd, sig) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
            Err(e) => return Err(format!("process {pid} cannot be signalled: {e}")),
        }
    }
    Ok(())
}

/// A live acknowledged command can still anchor its group after its launcher dies. If the
/// anchor is lost, do not signal a numeric group ID that may have been reused.
pub(crate) fn stop_anchored(group: u32, anchor: (u32, u64)) -> Result<bool, String> {
    let (anchor, started) = anchor;
    let anchor_fd = super::procs::pin(anchor)?;
    let still_owned = || {
        task_of(anchor).map(|t| {
            t.is_some_and(|t| !t.zombie && t.group == group as i32 && t.started == started)
        })
    };
    if !still_owned()? {
        return Ok(false);
    }
    for (pid, task) in processes()? {
        if pid == anchor || task.zombie || task.group != group as i32 {
            continue;
        }
        let Some(process) = Pid::from_raw(pid as i32) else {
            continue;
        };
        let fd = match pidfd_open(process, PidfdFlags::empty()) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::SRCH) => continue,
            Err(e) => return Err(format!("group member {pid} cannot be pinned: {e}")),
        };
        if !still_owned()? {
            return Ok(false);
        }
        if task_of(pid)?.is_some_and(|now| now.started == task.started && now.group == task.group) {
            kill_pinned(&fd, pid)?;
        }
    }
    if !still_owned()? {
        return Ok(false);
    }
    kill_pinned(&anchor_fd, anchor)?;
    Ok(true)
}

fn kill_pinned(fd: &rustix::fd::OwnedFd, pid: u32) -> Result<(), String> {
    match pidfd_send_signal(fd, Signal::KILL) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(e) => Err(format!("process {pid} cannot be stopped: {e}")),
    }
}

#[derive(Debug, Clone, Copy)]
struct Task {
    parent: u32,
    group: i32,
    started: u64,
    zombie: bool,
}

fn processes() -> Result<BTreeMap<u32, Task>, String> {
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
        if let Some(task) = task_of(pid)? {
            out.insert(pid, task);
        }
    }
    Ok(out)
}

fn task_of(pid: u32) -> Result<Option<Task>, String> {
    let path = PathBuf::from(format!("/proc/{pid}/stat"));
    let stat = match crate::bounded_io::text(&path) {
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
            // Fields 6-21 precede field 22, the start time.
            started: fields.nth(16)?.parse().ok()?,
        })
    };
    parse()
        .map(Some)
        .ok_or_else(|| format!("{}: malformed process identity", path.display()))
}

/// Before exec, the wrapper has an identifiable argv[0]. After exec its PID/start-time marker
/// identifies the same running program and the group it created.
fn shared(
    pid: u32,
    task: &Task,
    markers: &Path,
    tasks: &BTreeMap<u32, Task>,
) -> Result<bool, String> {
    let group = task.group as u32;
    if group == 0 || group == std::process::id() {
        return Ok(false);
    }
    let text = match crate::bounded_io::text(&markers.join(format!("{group}.share"))) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!(
                "the marker of shared group {group} could not be read: {e}"
            ));
        }
    };
    if let Some(text) = text {
        // A new process using a recycled group leader ID will have a different start time.
        let leader = match tasks.get(&group) {
            Some(leader) => Some(*leader),
            None if group == pid => Some(*task),
            None => task_of(group)?,
        };
        let start = text.trim().parse::<u64>().ok();
        return match leader {
            Some(leader) => Ok(start.is_none() || start == Some(leader.started)),
            None => Ok(true),
        };
    }
    handoff_argv0(group)
}

fn handoff_argv0(pid: u32) -> Result<bool, String> {
    // Inspect only the fixed argv[0] prefix of a candidate. Do not read its arguments.
    let result = crate::bounded_io::with_deadline(move || {
        let file = std::fs::File::open(format!("/proc/{pid}/cmdline"))?;
        let mut bytes = Vec::with_capacity(SHARED_ARGV0.len() + 1);
        file.take((SHARED_ARGV0.len() + 1) as u64)
            .read_to_end(&mut bytes)?;
        Ok(bytes.last() == Some(&0) && bytes[..bytes.len() - 1] == *SHARED_ARGV0.as_bytes())
    });
    match result {
        Ok(matches) => Ok(matches),
        Err(e) if super::procs::vanished(&e) => Ok(false),
        Err(e) => Err(format!(
            "the shared handoff of process {pid} cannot be read: {e}"
        )),
    }
}
