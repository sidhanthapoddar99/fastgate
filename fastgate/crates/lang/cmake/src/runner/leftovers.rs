//! What a first call of CTest left in the tests' working folders. A test that lost beside another
//! may leave a file it will not start over, such as a stored key it refuses to overwrite, so its
//! second attempt fails where it passes alone. So before a second attempt, the files the first call
//! made in the folders of the tests it tries again go, and only those: a file that was there
//! before stays, even if the first call changed it. Removing only what the failed call made can
//! turn a pass into a red, never a red into a pass. Only folders inside fastgate's own build folder
//! are touched, never the source tree.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The most entries a working folder may hold to be looked at. Each run that may try a test again
/// walks its folders, so a larger one, such as the root of a large build, keeps what the first call
/// made, as before. The tests of a project's own test folder seldom hold more.
const MOST: usize = 5000;

/// The regular files of each working folder before the first call.
pub(super) struct Before {
    folders: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
}

impl Before {
    /// Notes the regular files in each of `folders` that lies inside `build`. A folder that is
    /// outside it, or cannot be read, is left out, so nothing in it is ever removed.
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
