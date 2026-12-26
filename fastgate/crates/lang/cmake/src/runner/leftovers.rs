//! What a first call of CTest left in the tests' working folders. A test that lost beside another
//! may leave a file it will not start over, such as a stored key it refuses to overwrite, so its
//! second attempt fails where it passes alone. So before a second attempt, the files the first call
//! made in the folders of the tests it tries again go, and only those: a file that was there
//! before stays, even if the first call changed it. Removing only what the failed call made can
//! turn a pass into a red, never a red into a pass. Only folders inside fastgate's own build folder
//! are touched, never the source tree.
//!
//! The same pre-CTest look also notes regular files left behind in build working folders after a
//! run, along with their `(dev, ino, size, mtime, ctime)` stamp, so later looks ignore unchanged
//! test leftovers without deleting them.

use crate::changes::{Moment, moment};
use crate::folder::LEFTOVERS;
use fastgate_base::fs::{atomic, file};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The most entries a working folder may hold to be looked at. Each run that may try a test again
/// walks its folders, so a larger one, such as the root of a large build, keeps what the first call
/// made, as before. The tests of a project's own test folder seldom hold more.
const MOST: usize = 5000;

/// Identity and timestamps of a regular leftover file inside the build folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: Moment,
    ctime: Option<Moment>,
}

impl FileStamp {
    /// Returns the stamp of a regular file at `path` (links are not followed), or `None` if it is
    /// missing, unreadable, or not a regular file.
    pub(super) fn of(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let id = file::id_at(path).ok()?;
        let mtime = moment(meta.modified().ok()?);
        let ctime = file::changed(&meta);
        Some(Self {
            dev: id.device,
            ino: id.inode,
            len: meta.len(),
            mtime,
            ctime,
        })
    }
}

/// The regular files of each working folder before the first call.
pub(super) struct Before {
    folders: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
}

impl Before {
    /// Notes the regular files in each of `folders` that lies inside `build`. A folder that is
    /// outside it, or cannot be read, is left out, so nothing in it is ever removed or ignored.
    pub(super) fn look(build: &Path, folders: impl IntoIterator<Item = PathBuf>) -> Self {
        let Ok(build) = fs::canonicalize(build) else {
            return Self {
                folders: BTreeMap::new(),
            };
        };
        let mut all = BTreeMap::new();
        for folder in folders {
            let Ok(real) = fs::canonicalize(&folder) else {
                continue;
            };
            if !real.starts_with(&build) || all.contains_key(&real) {
                continue;
            }
            let mut files = BTreeSet::new();
            if walk(&real, &mut files).is_ok() {
                all.insert(real, files);
            }
        }
        Self { folders: all }
    }

    /// Removes the regular files that are in `folders` now and were not before, and gives them.
    pub(super) fn clear(&self, folders: &BTreeSet<PathBuf>) -> Result<Vec<PathBuf>, String> {
        let mut gone = Vec::new();
        for folder in folders {
            let Ok(real) = fs::canonicalize(folder) else {
                continue;
            };
            let Some(before) = self.folders.get(&real) else {
                continue;
            };
            let mut now = BTreeSet::new();
            walk(&real, &mut now).map_err(|why| format!("{}: {why}", real.display()))?;
            for file in now.difference(before) {
                fs::remove_file(file).map_err(|why| format!("{}: {why}", file.display()))?;
                gone.push(file.clone());
            }
        }
        Ok(gone)
    }

    /// Returns regular files now present in any tracked build working folder that were not there
    /// before the first call of CTest. Folders that now exceed `MOST` entries contribute none.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    pub(super) fn added(&self) -> Vec<PathBuf> {
        let mut added = Vec::new();
        for (folder, before) in &self.folders {
            let mut now = BTreeSet::new();
            if walk(folder, &mut now).is_ok() {
                added.extend(now.difference(before).cloned());
            }
        }
        added
    }
}

/// Persisted leftover notes beside `build` (`leftovers.json`), tracking which files in build
/// working folders were left by tests and still hold the same stamp.
#[cfg_attr(not(target_os = "linux"), expect(dead_code))]
pub(super) struct Notes {
    build: PathBuf,
    note_file: PathBuf,
    saved: BTreeMap<String, FileStamp>,
    skipped: BTreeSet<String>,
}

#[cfg_attr(not(target_os = "linux"), expect(dead_code))]
impl Notes {
    /// Loads `leftovers.json` beside `build` and computes which saved entries still match their
    /// on-disk stamp. Any entry whose stamp changed (e.g. written by the build) is not skipped.
    pub(super) fn load(build: &Path) -> Self {
        let real_build = fs::canonicalize(build).unwrap_or_else(|_| build.to_path_buf());
        let note_file = build.with_file_name(LEFTOVERS);
        let saved: BTreeMap<String, FileStamp> = fs::read(&note_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let skipped = saved
            .iter()
            .filter(|(rel, expected)| FileStamp::of(&real_build.join(rel)) == Some(**expected))
            .map(|(rel, _)| rel.clone())
            .collect();
        Self {
            build: real_build,
            note_file,
            saved,
            skipped,
        }
    }

    /// Build-dir-relative slash paths skipped before CTest because their leftover stamp still holds.
    pub(super) fn skipped(&self) -> &BTreeSet<String> {
        &self.skipped
    }

    /// Updates and saves `leftovers.json` after CTest ends: every file that was skipped before
    /// this run (with its current stamp if still a regular file) or newly appeared during CTest is
    /// recorded as a leftover. Returns the full set of leftover paths to skip when settling.
    pub(super) fn finish(&self, before: &Before) -> BTreeSet<String> {
        let mut after = BTreeMap::new();
        for (rel, old_stamp) in &self.saved {
            let full = self.build.join(rel);
            let Some(now_stamp) = FileStamp::of(&full) else {
                continue;
            };
            if self.skipped.contains(rel) || now_stamp == *old_stamp {
                after.insert(rel.clone(), now_stamp);
            }
        }
        for file in before.added() {
            let Some(rel) = file.strip_prefix(&self.build).ok().and_then(slashed) else {
                continue;
            };
            if let Some(stamp) = FileStamp::of(&file) {
                after.insert(rel, stamp);
            }
        }
        if let Ok(bytes) = serde_json::to_vec(&after) {
            let _ = atomic::write_unflushed(&self.note_file, &bytes);
        }
        after.into_keys().collect()
    }
}

fn slashed(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
    parts.map(|parts| parts.join("/"))
}

/// Every regular file under `folder`, without following a link. An error past `MOST` entries.
fn walk(folder: &Path, files: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    walk_counting(folder, files, &mut 0)
}

fn walk_counting(folder: &Path, files: &mut BTreeSet<PathBuf>, seen: &mut usize) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        *seen += 1;
        if *seen > MOST {
            return Err(io::Error::other(format!("more than {MOST} entries")));
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk_counting(&entry.path(), files, seen)?;
        } else if kind.is_file() {
            files.insert(entry.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
