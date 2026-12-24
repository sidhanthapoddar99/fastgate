//! Account for reusable passes and advisory trace state without treating refusal markers as entries.

use super::LockMode;
use super::{Mode, ORDINARY, Policy, Pruned, digest, fs, fs::Folder};
use crate::ordinary::only_copy;
use fastgate_store::CacheShare;
use rustix::fd::AsFd;
use rustix::fs::{AtFlags, Stat};
use std::ffi::{CString, OsStr};
use std::io;
use std::os::unix::ffi::OsStrExt;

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
    match ordinary(project)? {
        Some(dir) => Ok(totals(&inventory(&dir)?)),
        None => Ok((0, 0)),
    }
}

/// The project's folder of pass records, notes and disable markers.
pub(super) fn ordinary(project: Option<&Folder>) -> io::Result<Option<Folder>> {
    let Some(project) = project else {
        return Ok(None);
    };
    match project.child(CacheShare::Results.name())? {
        Some(results) => results.child(ORDINARY),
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
) -> io::Result<()> {
    let Some(dir) = ordinary(project)? else {
        return Ok(());
    };
    let mut entries = inventory(&dir)?;
    entries.sort_unstable_by(|a, b| {
        (fs::modified(&a.stat), &a.lane, &a.name).cmp(&(fs::modified(&b.stat), &b.lane, &b.name))
    });
    let (mut passes, mut traces) = totals(&entries);
    for entry in entries {
        let (used, limit, count) = if entry.trace() {
            (&mut traces, policy.max_trace_bytes, &mut pruned.traces)
        } else {
            (&mut passes, policy.max_pass_bytes, &mut pruned.passes)
        };
        let path = || dir.path().join(OsStr::from_bytes(entry.name.as_bytes()));
        let stays = || !entry.trace() && only_copy(&path());
        if (*used > limit || limit == 0) && !stays() {
            let bytes = fs::bytes(&entry.stat);
            match remove(entry, &dir, mode.applies())? {
                true => {
                    *used -= bytes;
                    *count += 1;
                    pruned.bytes += bytes;
                }
                false => pruned.busy = true,
            }
        }
    }
    Ok(())
}

fn remove(entry: Entry, dir: &Folder, apply: bool) -> io::Result<bool> {
    let Some(_lock) = dir.lock_guard(LockMode::TryExclusive)? else {
        return Ok(false);
    };
    let pass = !entry.trace();
    let bytes = fs::bytes(&entry.stat);
    let removed = entry.remove(dir, apply)?;
    if pass && apply && removed {
        super::super::automatic::removed(&dir.path(), bytes);
    }
    Ok(removed)
}

fn inventory(dir: &Folder) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for name in fs::entries(dir)? {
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
    if super::super::automatic::counts(name) {
        Some(Lane::Ordinary)
    } else if tagged("stat-", ".json")
        || tagged("files-", ".idx")
        || name == crate::maintenance::IGNORED_PENDING
    {
        // Losing a note or a checkout's file index costs time and never a pass.
        Some(Lane::Trace)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::files::Files;
    use crate::maintenance::{ORDINARY, Policy, prune, status};
    use crate::ordinary::Results;
    use fastgate_store::{Area, CacheShare, Home, ProjectId};
    use std::time::{Duration, Instant};

    #[test]
    fn a_checkouts_file_index_is_a_note_that_prune_removes() {
        let temp = tempfile::tempdir().unwrap();
        let home = Home::fixture(temp.path());
        let project = ProjectId::explicit("index-tests").unwrap();
        Results::open_verdict(&home, &project).unwrap();
        let folder = home.path(Area::Cache).join(project.folder_name());
        let folder = folder.join(CacheShare::Results.name()).join(ORDINARY);
        let checkout = tempfile::tempdir().unwrap();
        fastgate_base::test_git::git(checkout.path(), &["init", "-q"]);
        let repo = fastgate_workspace::git::Repo::open(checkout.path()).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        Files::look(&repo, &folder, &Default::default(), until).unwrap();
        assert_ne!(status(&home, Some(&project)).unwrap()[0].trace_bytes, 0);
        let removed = |max_trace_bytes| {
            let policy = Policy {
                max_pass_bytes: 0,
                max_trace_bytes,
            };
            prune(&home, Some(&project), policy, true).unwrap()[project.as_str()].traces
        };
        assert_eq!(removed(1 << 20), 0);
        assert_eq!(removed(0), 1);
        assert_eq!(status(&home, Some(&project)).unwrap()[0].trace_bytes, 0);
    }
}
