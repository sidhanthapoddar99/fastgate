//! Workers and their starter share the names of fresh as well as recompiled
//! units. One atomic file per distinct set avoids losing another worker's list.

use super::{AGAIN, atomic, checkout, regular, versions};
use crate::stale_guard::store_dir;
use fastgate_base::fs::upkeep;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const PREFIX: &str = "used-";
/// Avoid writing the same list for every invocation. Allow for that interval
/// when reading so every mention protects the unit for at least a day.
const REFRESH: std::time::Duration = std::time::Duration::from_secs(3600);

fn is_used_name(name: &std::ffi::OsStr) -> Option<&str> {
    let id = name.to_str()?.strip_prefix(PREFIX)?;
    upkeep::is_key(id, 32).then_some(id)
}

fn is_expired(meta: &fs::Metadata) -> bool {
    meta.modified()
        .ok()
        .is_some_and(|when| when.elapsed().unwrap_or_default() >= AGAIN + REFRESH)
}

/// Removes expired `used-*` notes beside the one just written so they do not
/// accumulate when a folder stays below its size limit.
fn prune_expired(dir: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if is_used_name(&entry.file_name()).is_none() {
            continue;
        }
        let path = entry.path();
        if path != keep
            && entry
                .metadata()
                .is_ok_and(|meta| meta.is_file() && is_expired(&meta))
        {
            let _ = fs::remove_file(path);
        }
    }
}

pub(crate) fn remember(build: &Path, keys: &BTreeSet<PathBuf>) {
    if keys.is_empty() || !versions::is_folder(build) {
        return;
    }
    let dir = store_dir(build);
    if !versions::is_folder(&dir) {
        let _ = atomic::create_dir(&dir);
    }
    if !versions::is_folder(&dir) || !checkout::same_disk(build, &dir) {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(keys) else {
        return;
    };
    let id = fastgate_base::hex::encode(&Sha256::digest(&bytes)[..16]);
    let path = dir.join(format!("{PREFIX}{id}"));
    if fs::symlink_metadata(&path).is_ok_and(|m| {
        m.is_file()
            && m.modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < REFRESH)
    }) {
        return;
    }
    if atomic::write_unflushed(&path, &bytes).is_ok() {
        prune_expired(&dir, &path);
    }
}

pub(super) fn read(build: &Path, clean: bool) -> Option<BTreeSet<PathBuf>> {
    let dir = store_dir(build);
    let mut used = BTreeSet::new();
    if !dir.try_exists().ok()? {
        return Some(used);
    }
    if !versions::is_folder(&dir) || !checkout::same_disk(build, &dir) {
        return None;
    }
    for entry in fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let Some(id) = is_used_name(&name) else {
            continue;
        };
        read_entry(&entry, id, clean, &mut used)?;
    }
    Some(used)
}

fn read_entry(
    entry: &fs::DirEntry,
    id: &str,
    clean: bool,
    used: &mut BTreeSet<PathBuf>,
) -> Option<()> {
    let path = entry.path();
    let meta = entry.metadata().ok()?;
    if is_expired(&meta) {
        if clean {
            let _ = fs::remove_file(path);
        }
        return Some(());
    }
    let bytes = regular::read(&path, 8 << 20).ok()??;
    let valid = fastgate_base::hex::encode(&Sha256::digest(&bytes)[..16]) == id;
    let parsed = valid
        .then(|| serde_json::from_slice::<Vec<PathBuf>>(&bytes).ok())
        .flatten();
    let Some(items) = parsed else {
        if clean {
            let _ = fs::remove_file(path);
        }
        return None;
    };
    used.extend(items);
    Some(())
}
