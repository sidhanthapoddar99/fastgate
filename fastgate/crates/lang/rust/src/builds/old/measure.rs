//! Sizing a whole Cargo build folder for the size limit and sizing one retired
//! unit for deletion are separate jobs: a limit walk counts hard links once and
//! ignores links or other mounts; a deletion counts only unlinked files on the
//! same disk and skips symlinks (removal unlinks them without following).

use super::versions;
use fastgate_base::fs::file::{self, FileId};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Result of measuring bytes a deletion would free.
pub(super) enum Freed {
    Bytes(u64),
    Gone,
    Failed,
}

/// Counts bytes inside `build` on the same disk, counting hard links once.
/// Ignores symlinks, other mounts, and entries removed by a concurrent build.
/// `None` when the time was up first.
pub fn folder_bytes(build: &Path, until: Option<Instant>) -> Option<u64> {
    let disk = versions::device(&build.symlink_metadata().ok()?);
    let mut bytes = 0u64;
    let mut links = HashSet::new();
    let mut dirs = vec![build.to_owned()];
    while let Some(dir) = dirs.pop() {
        if until.is_some_and(|end| Instant::now() >= end) {
            return None;
        }
        add_folder_dir(&dir, disk, &mut dirs, &mut links, &mut bytes)?;
    }
    Some(bytes)
}

fn add_folder_dir(
    dir: &Path,
    disk: u64,
    dirs: &mut Vec<PathBuf>,
    links: &mut HashSet<FileId>,
    bytes: &mut u64,
) -> Option<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Some(()),
        Err(_) => return None,
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        if meta.is_symlink() || versions::device(&meta) != disk {
            continue;
        }
        if meta.is_dir() {
            dirs.push(entry.path());
        } else if meta.is_file() && count_once(&entry.path(), &meta, links)? {
            *bytes = bytes.checked_add(meta.len())?;
        }
    }
    Some(())
}

fn count_once(path: &Path, meta: &fs::Metadata, links: &mut HashSet<FileId>) -> Option<bool> {
    if !file::has_other_names(meta) {
        return Some(true);
    }
    match file::id_with_metadata(path, meta) {
        Ok(id) => Some(links.insert(id)),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// Counts bytes deleting `root` frees: regular files with no other hard link on
/// the same disk. Skips symlinks; refuses another filesystem; treats a vanished
/// root as already gone.
pub(super) fn freed_bytes(root: &Path) -> Freed {
    let meta = match root.symlink_metadata() {
        Ok(meta) => meta,
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Freed::Gone,
        Err(_) => return Freed::Failed,
    };
    if meta.is_symlink() {
        return Freed::Bytes(0);
    }
    let disk = versions::device(&meta);
    let mut bytes = 0u64;
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        if add_freed_dir(&dir, disk, &mut dirs, &mut bytes).is_none() {
            return Freed::Failed;
        }
    }
    Freed::Bytes(bytes)
}

fn add_freed_dir(dir: &Path, disk: u64, dirs: &mut Vec<PathBuf>, bytes: &mut u64) -> Option<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Some(()),
        Err(_) => return None,
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        if meta.is_symlink() {
            continue;
        }
        if versions::device(&meta) != disk {
            return None;
        }
        if meta.is_dir() {
            dirs.push(entry.path());
        } else if meta.is_file() && !file::has_other_names(&meta) {
            *bytes = bytes.checked_add(meta.len())?;
        }
    }
    Some(())
}
