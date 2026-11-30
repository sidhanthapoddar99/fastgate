//! Reclaim unpinned RAM while admission still owns the decision to grant a waiting run.

use super::{Entry, State, Store, disk, state};
use crate::store::Admission;
use std::path::{Path, PathBuf};

struct Idle {
    path: PathBuf,
    entry: Entry,
    bytes: u64,
}

pub(crate) fn idle_for_admission(store: &Store, _admission: &Admission, needed: u64) -> bool {
    let root = disk::path(store);
    if !disk::exists(&root).unwrap_or(false) {
        return false;
    }
    let Ok(boot) = crate::store::boot_id() else {
        return false;
    };
    let Ok(buckets) = root.read_dir() else {
        return false;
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
        return false;
    }
    idle.sort_by(|a, b| (a.entry.used_at, &a.path).cmp(&(b.entry.used_at, &b.path)));
    let mut recovered = 0u64;
    for cache in idle {
        if let Ok(pin) = disk::pin(&cache.path)
            && disk::evict(&cache.path, &cache.entry, pin).is_ok()
        {
            recovered = recovered.saturating_add(cache.bytes);
            if recovered >= needed {
                break;
            }
        }
    }
    recovered > 0
}

fn candidate(store: &Store, path: &Path, boot: &str) -> Option<Idle> {
    let entry = disk::entry(path, boot).ok()?;
    let State::Idle(bytes) = state(store, path, &entry).ok()? else {
        return None;
    };
    Some(Idle {
        path: path.to_path_buf(),
        entry,
        bytes,
    })
}
