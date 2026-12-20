//! An installed package entry in the proof: a file by its stamp, a folder by its entries
//! without the caches that a program importing the package writes there.

use super::super::stamp::Stamp;
use super::Directories;
use crate::key::feed;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

impl Directories {
    /// The revision of an installed package entry. A file counts by its stamp. A folder counts
    /// by its entries, without the caches that a program importing the package writes there,
    /// such as Python's `__pycache__`: the folder's own stamp moves with those though nothing
    /// the key holds did, while a file added, removed, replaced or rewritten beside them shows.
    pub(super) fn installed(&self, path: &Path) -> Option<[u8; 32]> {
        let (meta, stamp) = Stamp::behind(path).ok()??;
        if !meta.is_dir() {
            return Some(stamp.digest());
        }
        let mut seen = self.packages.lock().ok()?;
        if let Some(revision) = seen.get(path) {
            return Some(*revision);
        }
        let revision = package_folder(path, stamp)?;
        seen.insert(path.into(), revision);
        Some(revision)
    }
}

/// A package folder's own id and its entries that are not caches, each by name and by what says
/// it is the same entry.
fn package_folder(path: &Path, own: Stamp) -> Option<[u8; 32]> {
    let mut entries = BTreeMap::new();
    for entry in std::fs::read_dir(path).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let shown = name.to_string_lossy();
        let kind = entry.file_type().ok()?;
        if crate::outputs::cache_name(&shown)
            || crate::files::ignored::noise(&shown, kind.is_symlink())
        {
            continue;
        }
        let (_, stamp) = Stamp::at(&entry.path()).ok()??;
        entries.insert(name, stamp.installed(kind.is_dir()));
    }
    let mut hash = Sha256::new_with_prefix(b"fastgate-installed-folder-v1\0");
    hash.update(own.installed(true).map(u64::to_le_bytes).concat());
    for (name, numbers) in &entries {
        let numbers = numbers.map(u64::to_le_bytes).concat();
        feed(&mut hash, name.as_encoded_bytes(), &numbers);
    }
    Some(hash.finalize().into())
}
