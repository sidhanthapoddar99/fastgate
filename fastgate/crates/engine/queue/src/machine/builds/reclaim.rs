//! Reclaim unpinned RAM while admission still owns the decision to grant a waiting run.

use super::{Entry, State, Store, disk, state};
use fastgate_base::bounded_io;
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

pub(crate) fn idle_for_admission(store: &Store, needed: u64) -> bool {
    let store = store.clone();
    bounded_io::cache_before(super::cache_cutoff(), move || reclaim(&store, needed))
        .unwrap_or(false)
}

fn reclaim(store: &Store, needed: u64) -> io::Result<bool> {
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
        .filter_map(|item| candidate(store, &item.path(), boot))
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
    let mut recovered = 0u64;
    for cache in idle {
        super::check_deadline()?;
        if let Ok(pin) = disk::pin(&cache.path)
            && disk::evict(&cache.path, &cache.entry, pin).is_ok()
        {
            recovered = recovered.saturating_add(cache.bytes);
            if recovered >= needed {
                break;
            }
        }
    }
    Ok(recovered > 0)
}

fn candidate(store: &Store, path: &Path, boot: &str) -> Option<Idle> {
    let mut entry = disk::entry(path, boot).ok()?;
    let State::Idle(bytes @ 1..) = state(store, path, &mut entry, true).ok()? else {
        return None;
    };
    Some(Idle {
        path: path.to_path_buf(),
        entry,
        bytes,
    })
}
