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

pub(crate) fn remember(build: &Path, keys: &BTreeSet<PathBuf>) {
    if keys.is_empty() {
        return;
    }
    let dir = store_dir(build);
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
    let _ = atomic::write_unflushed(&path, &bytes);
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
        let Some(id) = name.to_str()?.strip_prefix(PREFIX) else {
            continue;
        };
        if !upkeep::is_key(id, 32) {
            continue;
        }
        let path = entry.path();
        let bytes = regular::read(&path, 8 << 20).ok()??;
        if fastgate_base::hex::encode(&Sha256::digest(&bytes)[..16]) != id {
            return None;
        }
        if entry
            .metadata()
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .unwrap_or_default()
            < AGAIN + REFRESH
        {
            used.extend(serde_json::from_slice::<Vec<PathBuf>>(&bytes).ok()?);
        } else if clean {
            let _ = fs::remove_file(path);
        }
    }
    Some(used)
}
