//! The project folder is locked while any invocation may still publish run files.

use super::{LockMode, Mode, Pruned, fs, fs::Folder};
use crate::maintenance::PRUNING_RUN_PREFIX;
use fastgate_base::fs::flock::FileLock;
use fastgate_store::{Area, Home, ProjectId};
use rustix::fs::{AtFlags, RenameFlags, Stat, renameat_with};
use rustix::io::Errno;
use std::ffi::{CStr, CString};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub struct RunActivity {
    _locked: FileLock,
}

impl RunActivity {
    pub fn start(home: &Home, project: &ProjectId) -> io::Result<Self> {
        let (path, _) = home
            .project_dir(Area::Runs, project)
            .map_err(io::Error::other)?;
        let folder = Folder::open(&path)?.ok_or(io::ErrorKind::NotFound)?;
        folder.lock(LockMode::Shared)?;
        Ok(Self {
            _locked: folder.locked(),
        })
    }
}

/// A dead coordinator can leave a guarded worker on its lease. Check the same ledger used
/// for admission before retiring any process-owned folder whose creator has already exited.
pub(super) fn queue_idle(path: &Path, project: &str) -> bool {
    let Ok(store) = fastgate_queue::Store::existing(path) else {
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
    mode: Mode,
    now: SystemTime,
    pruned: &mut Pruned,
    idle: impl Fn() -> io::Result<bool>,
) -> io::Result<()> {
    mode.checkpoint()?;
    let Some(project) = project else {
        return Ok(());
    };
    let Some(_lock) = project.lock_guard(LockMode::TryExclusive)? else {
        pruned.busy = true;
        return Ok(());
    };
    let age = Duration::from_secs(u64::from(days) * 86_400);
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(age)
        .as_secs();
    let cutoff = i64::try_from(seconds).unwrap_or(i64::MAX);
    let mut removals = candidates(project, cutoff, mode)?;
    let logs = project.child("logs")?;
    if let Some(logs) = &logs {
        removals.extend(candidates(logs, cutoff, mode)?);
    }
    // Snapshot lease activity only after proving every candidate's creator has left.
    let pending = removals
        .iter()
        .any(|entry| entry.state == Retirement::NeedsQueue)
        && !idle()?;
    for entry in removals {
        mode.checkpoint()?;
        if entry.state == Retirement::NeedsQueue && pending {
            pruned.busy = true;
        } else {
            remove_candidate(entry, mode, pruned)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Retirement {
    Published,
    NeedsQueue,
    Removing,
}

struct Candidate<'a> {
    parent: &'a Folder,
    name: CString,
    stat: Stat,
    state: Retirement,
}

fn candidates(dir: &Folder, cutoff: i64, mode: Mode) -> io::Result<Vec<Candidate<'_>>> {
    let mut removals = Vec::new();
    for name in fs::entries(dir)? {
        mode.checkpoint()?;
        let name = name?;
        let Some(stat) = fs::stat(dir, &name)?.filter(fs::directory) else {
            continue;
        };
        if let Some(state) = retirement(dir, &name, &stat, cutoff)? {
            removals.push(Candidate {
                parent: dir,
                name,
                stat,
                state,
            });
        }
    }
    Ok(removals)
}

fn retirement(
    parent: &Folder,
    name: &CStr,
    stat: &Stat,
    cutoff: i64,
) -> io::Result<Option<Retirement>> {
    let Ok(id) = name.to_str() else {
        return Ok(None);
    };
    if let Some(id) = id.strip_prefix(PRUNING_RUN_PREFIX) {
        let known = lint_report(id) || owner(id).is_some();
        return Ok(known.then_some(Retirement::Removing));
    }
    if fs::modified(stat).0 >= cutoff {
        return Ok(None);
    }
    if lint_report(id) {
        // Older versions published this report atomically as their final artifact.
        let Some(dir) = parent.child(name)? else {
            return Ok(None);
        };
        return Ok(fs::stat(&dir, "lint-tests.sarif")?
            .is_some_and(|stat| fs::regular(&stat))
            .then_some(Retirement::Published));
    }
    let Some(pid) = owner(id) else {
        return Ok(None);
    };
    // Older executables do not take the project lock. Their run IDs name the creator.
    // A reused PID delays cleanup. Only a definite absence permits pruning.
    Ok(matches!(
        rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()),
        Err(Errno::SRCH)
    )
    .then_some(Retirement::NeedsQueue))
}

fn lint_report(id: &str) -> bool {
    id.strip_prefix("run-").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn remove_candidate(entry: Candidate<'_>, mode: Mode, pruned: &mut Pruned) -> io::Result<()> {
    let Some(child) = entry.parent.child(&entry.name)? else {
        return Ok(());
    };
    let bytes = if mode.measures() {
        tree_size(&child)?
    } else {
        0
    };
    if !mode.applies() {
        pruned.runs += 1;
        pruned.bytes += bytes;
        return Ok(());
    }
    mode.checkpoint()?;
    if !fs::stat(entry.parent, &entry.name)?.is_some_and(|current| fs::same(&entry.stat, &current))
    {
        pruned.busy = true;
        return Ok(());
    }
    let name = begin_removal(&entry, mode)?;
    if remove_tree(entry.parent, &name, &child, &entry.stat, mode)? {
        pruned.runs += 1;
        pruned.bytes += bytes;
    } else {
        pruned.busy = true;
    }
    Ok(())
}

fn begin_removal(entry: &Candidate<'_>, mode: Mode) -> io::Result<CString> {
    if !matches!(mode, Mode::Automatic(_)) || entry.state == Retirement::Removing {
        return Ok(entry.name.clone());
    }
    // If the deadline interrupts deletion, the next sweep can resume without depending on
    // the directory's new modification time or a queue check for an already retired run.
    let name = CString::new([PRUNING_RUN_PREFIX.as_bytes(), entry.name.to_bytes()].concat())?;
    renameat_with(
        entry.parent,
        &entry.name,
        entry.parent,
        &name,
        RenameFlags::NOREPLACE,
    )?;
    Ok(name)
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

fn remove_tree(
    parent: &Folder,
    name: &CStr,
    dir: &Folder,
    stat: &Stat,
    mode: Mode,
) -> io::Result<bool> {
    mode.checkpoint()?;
    if !fs::stat(parent, name)?.is_some_and(|current| fs::same(stat, &current)) {
        return Ok(false);
    }
    for entry in fs::entries(dir)? {
        mode.checkpoint()?;
        let entry = entry?;
        let Some(stat) = fs::stat(dir, &entry)? else {
            continue;
        };
        if fs::directory(&stat) {
            if let Some(child) = dir.child(&entry)? {
                remove_tree(dir, &entry, &child, &stat, mode)?;
            }
        } else {
            fs::unlink(dir, &entry, AtFlags::empty())?;
        }
    }
    mode.checkpoint()?;
    fs::unlink(parent, name, AtFlags::REMOVEDIR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn an_expired_sweep_leaves_a_retired_directory_for_the_next_prune() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Folder::open(temp.path()).unwrap().unwrap();
        let name = c"123-2147483647";
        std::fs::create_dir(temp.path().join("123-2147483647")).unwrap();
        let child = dir.child(name).unwrap().unwrap();
        let stat = fs::stat(&dir, name).unwrap().unwrap();

        let candidate = Candidate {
            parent: &dir,
            name: name.to_owned(),
            stat,
            state: Retirement::NeedsQueue,
        };
        let mode = Mode::Automatic(Instant::now());
        let staged = begin_removal(&candidate, mode).unwrap();
        let stopped = remove_tree(&dir, &staged, &child, &stat, mode).unwrap_err();
        assert_eq!(stopped.kind(), io::ErrorKind::TimedOut);
        assert!(dir.child(name).unwrap().is_none());

        let mut pruned = Pruned::default();
        prune(
            Some(&dir),
            30,
            Mode::Apply,
            SystemTime::now(),
            &mut pruned,
            || panic!("a staged directory already has retirement proof"),
        )
        .unwrap();
        assert!(dir.child(&staged).unwrap().is_none());
        assert_eq!(pruned.runs, 1);
    }
}
