//! Process-group fallback. Inspect a numeric group only while the leader is pinned or the
//! group is still present. Send to pinned members, with their membership checked after pinning.

use rustix::process::{Pid, PidfdFlags, Signal, getpgrp, pidfd_open, pidfd_send_signal};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

pub(crate) fn members() -> Result<BTreeSet<u32>, String> {
    members_of(getpgrp())
}

pub(crate) fn members_of(group: Pid) -> Result<BTreeSet<u32>, String> {
    let group = group.as_raw_nonzero().get();
    let mut members = BTreeSet::new();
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
        if group == member_group(&entry.path().join("stat"))?.unwrap_or(0) {
            members.insert(pid);
        }
    }
    Ok(members)
}

// /proc/<pid>/stat gives the state, parent and process group after the escaped process name.
// A process can be visible here and have no group in this PID namespace.
fn member_group(path: &Path) -> Result<Option<i32>, String> {
    let stat = match crate::bounded_io::text(path) {
        Ok(stat) => stat,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let malformed = || format!("{}: no process group and state", path.display());
    let (_, fields) = stat.rsplit_once(") ").ok_or_else(malformed)?;
    let mut fields = fields.split_whitespace();
    if matches!(fields.next(), Some("Z" | "X")) {
        return Ok(None);
    }
    fields
        .nth(1)
        .and_then(|g| g.parse().ok())
        .map(Some)
        .ok_or_else(malformed)
}

pub(crate) fn signal(sig: Signal) -> Result<(), String> {
    let me = std::process::id();
    let group = getpgrp().as_raw_nonzero().get();
    for pid in members()?.into_iter().filter(|p| *p != me) {
        let p = Pid::from_raw(pid as i32).ok_or("no process ID")?;
        let fd = match pidfd_open(p, PidfdFlags::empty()) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::SRCH) => continue,
            Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
        };
        if member_group(Path::new(&format!("/proc/{pid}/stat")))? != Some(group) {
            continue;
        }
        match pidfd_send_signal(&fd, sig) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
            Err(e) => return Err(format!("process {pid} cannot be signalled: {e}")),
        }
    }
    Ok(())
}
