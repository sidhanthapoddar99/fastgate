//! The project folder is locked while any invocation may still publish run files.

use super::{Pruned, fs, fs::Folder};
use fast_gate_home::{Area, Home, ProjectId};
use rustix::fs::{AtFlags, FlockOperation, Stat};
use rustix::io::Errno;
use std::ffi::{CStr, CString};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub struct RunActivity {
    _locked: Folder,
}

impl RunActivity {
    pub fn start(home: &Home, project: &ProjectId) -> io::Result<Self> {
        let (path, _) = home
            .project_dir(Area::Runs, project)
            .map_err(io::Error::other)?;
        let folder = Folder::open(&path)?.ok_or(io::ErrorKind::NotFound)?;
        folder.lock(FlockOperation::LockShared)?;
        Ok(Self { _locked: folder })
    }
}

/// A dead coordinator can leave a guarded worker on its lease. Check the same ledger used
/// for admission before retiring any process-owned folder whose creator has already exited.
pub(super) fn queue_idle(path: &Path, project: &str) -> bool {
    let Ok(store) = fast_gate_queue::Store::existing(path) else {
        return false;
    };
    let Some(store) = store else { return true };
    store.scan().is_ok_and(|scan| {
        scan.damaged.is_empty()
            && !scan
                .leases
                .iter()
                .any(|lease| lease.lease.ticket.who.project == project)
            && !scan
                .tickets
                .iter()
                .chain(&scan.stalled)
                .any(|ticket| ticket.who.project == project)
    })
}

pub(super) fn size(project: Option<&Folder>) -> io::Result<u64> {
    project.map_or(Ok(0), tree_size)
}

pub(super) fn prune(
    project: Option<&Folder>,
    days: u32,
    apply: bool,
    now: SystemTime,
    pruned: &mut Pruned,
    idle: impl Fn() -> bool,
) -> io::Result<()> {
    let Some(project) = project else {
        return Ok(());
    };
    if !project.lock(FlockOperation::NonBlockingLockExclusive)? {
        pruned.busy = true;
        return Ok(());
    }
    let age = Duration::from_secs(u64::from(days) * 86_400);
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(age)
        .as_secs();
    let cutoff = i64::try_from(seconds).unwrap_or(i64::MAX);
    let mut removals = candidates(project, cutoff)?;
    let logs = project.child("logs")?;
    if let Some(logs) = &logs {
        removals.extend(candidates(logs, cutoff)?);
    }
    // Snapshot lease activity only after proving every candidate's creator has left.
    let pending = removals.iter().any(|entry| entry.queued) && !idle();
    for entry in removals {
        if entry.queued && pending {
            pruned.busy = true;
            continue;
        }
        let Some(child) = entry.parent.child(&entry.name)? else {
            continue;
        };
        let bytes = tree_size(&child)?;
        if !apply || remove_tree(entry.parent, &entry.name, &child, &entry.stat)? {
            pruned.runs += 1;
            pruned.bytes += bytes;
        }
    }
    Ok(())
}

struct Candidate<'a> {
    parent: &'a Folder,
    name: CString,
    stat: Stat,
    queued: bool,
}

fn candidates(dir: &Folder, cutoff: i64) -> io::Result<Vec<Candidate<'_>>> {
    let mut removals = Vec::new();
    for name in fs::entries(dir)? {
        let name = name?;
        let Some(stat) = fs::stat(dir, &name)?.filter(fs::directory) else {
            continue;
        };
        if fs::modified(&stat).0 >= cutoff {
            continue;
        }
        let Some(child) = dir.child(&name)? else {
            continue;
        };
        if let Some(queued) = retired(&name, &child)? {
            removals.push(Candidate {
                parent: dir,
                name,
                stat,
                queued,
            });
        }
    }
    Ok(removals)
}

fn retired(name: &CStr, dir: &Folder) -> io::Result<Option<bool>> {
    let Ok(name) = name.to_str() else {
        return Ok(None);
    };
    if name.starts_with("run-") {
        // The temporary-directory writer atomically publishes this as its final artifact.
        return Ok(fs::stat(dir, "lint-tests.sarif")?
            .is_some_and(|stat| fs::regular(&stat))
            .then_some(false));
    }
    let Some(pid) = owner(name) else {
        return Ok(None);
    };
    // Older executables do not take the project lock. Their run IDs name the creator.
    // A reused PID delays cleanup. Only a definite absence permits pruning.
    Ok(matches!(
        rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()),
        Err(Errno::SRCH)
    )
    .then_some(true))
}

fn owner(name: &str) -> Option<rustix::process::Pid> {
    let (start, rest) = name.split_once('-')?;
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return None;
    }
    let (start, pid) = match rest.split_once('-') {
        Some((pid, counter)) if counter.parse::<u32>().is_ok() => (
            u64::from_str_radix(start, 16).ok()?,
            i32::from_str_radix(pid, 16).ok()?,
        ),
        None => (start.parse().ok()?, rest.parse().ok()?),
        _ => return None,
    };
    (start > 0 && pid > 0).then_some(rustix::process::Pid::from_raw(pid)?)
}

fn tree_size(dir: &Folder) -> io::Result<u64> {
    let mut bytes = 0u64;
    for name in fs::entries(dir)? {
        let name = name?;
        if let Some(stat) = fs::stat(dir, &name)? {
            if fs::regular(&stat) {
                bytes = bytes.saturating_add(fs::bytes(&stat));
            } else if fs::directory(&stat)
                && let Some(child) = dir.child(&name)?
            {
                bytes = bytes.saturating_add(tree_size(&child)?);
            }
        }
    }
    Ok(bytes)
}

fn remove_tree(parent: &Folder, name: &CStr, dir: &Folder, stat: &Stat) -> io::Result<bool> {
    if !fs::stat(parent, name)?.is_some_and(|current| fs::same(stat, &current)) {
        return Ok(false);
    }
    for entry in fs::entries(dir)? {
        let entry = entry?;
        let Some(stat) = fs::stat(dir, &entry)? else {
            continue;
        };
        if fs::directory(&stat) {
            if let Some(child) = dir.child(&entry)? {
                remove_tree(dir, &entry, &child, &stat)?;
            }
        } else {
            fs::unlink(dir, &entry, AtFlags::empty())?;
        }
    }
    fs::unlink(parent, name, AtFlags::REMOVEDIR)
}
