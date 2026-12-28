//! Reclaim unpinned RAM while admission still owns the decision to grant a waiting run.

use super::{Entry, State, Store, disk, state};
use crate::machine::cgroup;
use fastgate_base::{bounded_io, kernel_files};
use std::io;
use std::path::{Path, PathBuf};

struct Idle {
    path: PathBuf,
    entry: Entry,
    bytes: u64,
}

/// Only an estimate for sizing the offer. Never issue a grant against these bytes.
/// A busy catalogue, a pinned payload or an unproven retirement gives no credit.
pub(crate) fn idle_bytes(store: &Store) -> u64 {
    let root = disk::path(store);
    if !disk::exists(&root).unwrap_or(false) {
        return 0;
    }
    let store = store.clone();
    bounded_io::cache_before(super::cache_cutoff(), move || {
        let _lock = disk::lock_catalogue(&root)?;
        let boot = crate::store::boot_id().map_err(|_| io::Error::other("missing boot id"))?;
        let mut bytes = 0u64;
        for item in root.read_dir()? {
            super::check_deadline()?;
            let path = item?.path();
            if let Ok(entry) = disk::entry(&path, boot)
                && entry.packages.is_none()
                && let Ok(_pin) = disk::pin(&path)
                && super::writer_retired(&store, &entry)
            {
                bytes = bytes.saturating_add(entry.idle.unwrap_or(entry.retained));
            }
        }
        Ok(bytes)
    })
    .unwrap_or(0)
}

pub(crate) fn idle_for_admission(store: &Store, needed: u64, limit: Option<&Path>) -> bool {
    let store = store.clone();
    let limit = limit.map(Path::to_owned);
    bounded_io::cache_before(super::cache_cutoff(), move || {
        reclaim(&store, needed, limit.as_deref())
    })
    .unwrap_or(false)
}

fn reclaim(store: &Store, needed: u64, limit: Option<&Path>) -> io::Result<bool> {
    let root = disk::path(store);
    if !disk::exists(&root).unwrap_or(false) {
        return Ok(false);
    }
    let _catalogue = disk::lock_catalogue(&root)?;
    let Ok(boot) = crate::store::boot_id() else {
        return Ok(false);
    };
    let Ok(buckets) = root.read_dir() else {
        return Ok(false);
    };
    let mut idle: Vec<Idle> = buckets
        .flatten()
        .filter_map(|item| candidate(store, &item.path(), boot, limit))
        .collect();
    if idle
        .iter()
        .map(|cache| cache.bytes)
        .fold(0, u64::saturating_add)
        < needed
    {
        return Ok(false);
    }
    idle.sort_by(|a, b| (a.entry.used_at, &a.path).cmp(&(b.entry.used_at, &b.path)));
    evict(idle, needed, limit)
}

fn evict(idle: Vec<Idle>, needed: u64, limit: Option<&Path>) -> io::Result<bool> {
    let mut before = limit.and_then(|dir| charged(dir, needed));
    if limit.is_some() && before.is_none_or(|(_, shmem)| shmem < needed) {
        return Ok(false);
    }
    let mut recovered = 0u64;
    for cache in idle {
        super::check_deadline()?;
        let Ok(pin) = disk::pin(&cache.path) else {
            continue;
        };
        if disk::evict(&cache.path, &cache.entry, pin).is_err() {
            continue;
        }
        let mut freed = cache.bytes;
        if let Some(dir) = limit {
            // The last writer may have inherited pages charged to a different slice.
            let after = charged(dir, needed);
            let Some(((old, shared), (new, left))) = before.zip(after) else {
                return Ok(true);
            };
            if new >= old || left >= shared {
                return Ok(true);
            }
            freed = freed.min(old - new).min(shared - left);
            before = after;
        }
        recovered = recovered.saturating_add(freed);
        if recovered >= needed {
            break;
        }
    }
    Ok(recovered > 0)
}

/// If the missing breakdown alone could cover the shortage, let admission
/// read again. It might be newly cached files rather than a need to evict.
fn charged(dir: &Path, needed: u64) -> Option<(u64, u64)> {
    let (current, stats) = cgroup::current_and_stats(dir)?;
    let of = |name| kernel_files::keyed(&stats, name);
    let accounted = of("anon")?
        .saturating_add(of("file")?)
        .saturating_add(of("kernel")?);
    if current.saturating_sub(accounted) >= needed {
        return None;
    }
    Some((current, of("shmem")?))
}

fn candidate(store: &Store, path: &Path, boot: &str, limit: Option<&Path>) -> Option<Idle> {
    let mut entry = disk::entry(path, boot).ok()?;
    if entry.packages.is_some() {
        return None;
    }
    if let (Some(dir), Some(writer)) = (limit, &entry.slice)
        && !writer.starts_with(dir)
    {
        return None;
    }
    let State::Idle(bytes @ 1..) = state(store, path, &mut entry, true).ok()? else {
        return None;
    };
    Some(Idle {
        path: path.to_path_buf(),
        entry,
        bytes,
    })
}
