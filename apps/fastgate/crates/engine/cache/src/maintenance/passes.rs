//! Account for reusable passes and advisory trace state without treating refusal markers as entries.

use super::LockMode;
use super::{Mode, ORDINARY, Policy, Pruned, digest, fs, fs::Folder};
use fastgate_base::fs::{flock::FileLock, regular};
use fastgate_store::CacheShare;
use rustix::fd::AsFd;
use rustix::fs::{AtFlags, Stat};
use std::path::Path;
use std::{ffi::CString, io};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Lane {
    Ordinary,
    Trace,
}

struct Entry {
    stat: Stat,
    name: CString,
    lane: Lane,
}

impl Entry {
    fn trace(&self) -> bool {
        self.lane == Lane::Trace
    }

    fn remove(self, folder: &impl AsFd, apply: bool) -> io::Result<bool> {
        if !fs::stat(folder, &self.name)?.is_some_and(|current| fs::same(&self.stat, &current)) {
            return Ok(false);
        }
        Ok(!apply || fs::unlink(folder, &self.name, AtFlags::empty())?)
    }
}

pub(super) fn sizes(project: Option<&Folder>) -> io::Result<(u64, u64)> {
    let Some(results) = results(project)? else {
        return Ok((0, 0));
    };
    Ok(totals(&inventory(
        results.child(ORDINARY)?.as_ref(),
        Mode::Preview,
    )?))
}

fn results(project: Option<&Folder>) -> io::Result<Option<Folder>> {
    match project {
        Some(project) => project.child(CacheShare::Results.name()),
        None => Ok(None),
    }
}

fn totals(entries: &[Entry]) -> (u64, u64) {
    entries
        .iter()
        .fold((0u64, 0u64), |(passes, traces), entry| {
            let bytes = fs::bytes(&entry.stat);
            if entry.trace() {
                (passes, traces.saturating_add(bytes))
            } else {
                (passes.saturating_add(bytes), traces)
            }
        })
}

pub(super) fn prune(
    project: Option<&Folder>,
    policy: Policy,
    mode: Mode,
    pruned: &mut Pruned,
) -> io::Result<u64> {
    mode.checkpoint()?;
    let Some(results) = results(project)? else {
        return Ok(0);
    };
    let ordinary = results.child(ORDINARY)?;
    let mut entries = inventory(ordinary.as_ref(), mode)?;
    entries.sort_unstable_by(|a, b| {
        (fs::modified(&a.stat), &a.lane, &a.name).cmp(&(fs::modified(&b.stat), &b.lane, &b.name))
    });
    let (mut passes, mut traces) = totals(&entries);
    for entry in entries {
        mode.checkpoint()?;
        let (used, limit, count) = if entry.trace() {
            (&mut traces, policy.max_trace_bytes, &mut pruned.traces)
        } else {
            (&mut passes, policy.max_pass_bytes, &mut pruned.passes)
        };
        if *used > limit || limit == 0 {
            let bytes = fs::bytes(&entry.stat);
            match remove(entry, ordinary.as_ref(), mode.applies())? {
                true => {
                    *used -= bytes;
                    *count += 1;
                    pruned.bytes += bytes;
                }
                false => pruned.busy = true,
            }
        }
    }
    Ok(passes)
}

fn remove(entry: Entry, ordinary: Option<&Folder>, apply: bool) -> io::Result<bool> {
    let Some(dir) = ordinary else {
        return Ok(false);
    };
    let Some(_lock) = dir.lock_guard(LockMode::TryExclusive)? else {
        return Ok(false);
    };
    remove_ordinary(dir, entry, apply)
}

fn remove_ordinary(dir: &Folder, entry: Entry, apply: bool) -> io::Result<bool> {
    let name = entry.name.to_str().map_err(io::Error::other)?;
    let _legacy = if name.starts_with("trace-history-") {
        match legacy_trace_lock(&dir.path().join(name)) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    entry.remove(dir, apply)
}

fn inventory(ordinary: Option<&Folder>, mode: Mode) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let Some(dir) = ordinary else {
        return Ok(entries);
    };
    for name in fs::entries(dir)? {
        mode.checkpoint()?;
        let name = name?;
        if let Some(lane) = name.to_str().ok().and_then(ordinary_kind)
            && let Some(stat) = fs::stat(dir, &name)?
            && fs::regular(&stat)
        {
            entries.push(Entry { stat, name, lane });
        }
    }
    Ok(entries)
}

fn ordinary_kind(name: &str) -> Option<Lane> {
    let tagged = |prefix, suffix| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
            .is_some_and(digest)
    };
    if tagged("pass-", ".json") {
        Some(Lane::Ordinary)
    } else if tagged("trace-history-", ".json")
        || tagged("trace-gap-", "")
        || tagged("stat-", ".json")
    {
        Some(Lane::Trace)
    } else {
        None
    }
}

/// Older versions still take a sidecar flock for this history entry.
pub(crate) fn legacy_trace_lock(path: &Path) -> io::Result<Option<FileLock>> {
    regular::open(&path.with_extension("lock"))
        .map_err(|error| {
            io::Error::other(format!("trace history lock could not be read: {error:?}"))
        })?
        .map(|file| {
            FileLock::try_exclusive(file).map_err(|error| match error {
                std::fs::TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
                std::fs::TryLockError::Error(error) => error,
            })
        })
        .transpose()
}
