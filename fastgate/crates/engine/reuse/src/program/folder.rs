//! A program's working folder: every file below it that is an input, sorted by path.

use super::{Hash, Hasher};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Past this many files a folder is not told, so a test run from the top of a large build costs
/// a bounded walk.
const MOST: usize = 200_000;

/// The digest of every file below `dir`, by its path from `dir` and its content, links followed.
/// `skip` names the paths, relative with `/`, whose files are not the program's input, such as
/// the build tool's own or another program's. An error when a file cannot be read or a link loops,
/// because the folder cannot then be told.
pub fn folder(dir: &Path, skip: &dyn Fn(&str) -> bool, hash: Hasher<'_>) -> Result<Hash, String> {
    files(dir, skip, hash).map(|files| files.digest())
}

/// Every file below `dir` that [`folder`] counts, each by its path from `dir` and its content.
pub fn files(dir: &Path, skip: &dyn Fn(&str) -> bool, hash: Hasher<'_>) -> Result<Files, String> {
    let mut walk = Walk {
        skip,
        hash,
        files: Vec::new(),
        entered: BTreeSet::new(),
    };
    walk.enter(dir, "")?;
    walk.files.sort_unstable();
    Ok(Files(walk.files))
}

/// The files of a folder or file set, sorted by path, each with its content digest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Files(Vec<(String, Hash)>);

impl Files {
    /// Builds from an already-sorted list of `(path, digest)` pairs.
    pub fn from_sorted(mut entries: Vec<(String, Hash)>) -> Self {
        entries.sort_unstable();
        Self(entries)
    }

    /// The digest the key holds: each path with its length and its content.
    pub fn digest(&self) -> Hash {
        let mut sum = Sha256::new();
        for (path, content) in &self.0 {
            sum.update((path.len() as u64).to_le_bytes());
            sum.update(path.as_bytes());
            sum.update(content);
        }
        sum.finalize().into()
    }

    /// The paths that came, went or changed from `before` to these, in order.
    pub fn changed_from(&self, before: &Files) -> Vec<String> {
        let (old, new) = (index(before), index(self));
        let mut changed: Vec<String> = new
            .iter()
            .filter(|(path, content)| old.get(*path) != Some(*content))
            .map(|(path, _)| (*path).to_owned())
            .collect();
        changed.extend(
            old.keys()
                .filter(|path| !new.contains_key(*path))
                .map(|path| (*path).to_owned()),
        );
        changed.sort_unstable();
        changed
    }
}

fn index(files: &Files) -> BTreeMap<&str, &Hash> {
    files
        .0
        .iter()
        .map(|(path, content)| (path.as_str(), content))
        .collect()
}

struct Walk<'a> {
    skip: &'a dyn Fn(&str) -> bool,
    hash: Hasher<'a>,
    files: Vec<(String, Hash)>,
    /// The real folders on the way to the one being walked, so a link back to one is a loop.
    entered: BTreeSet<PathBuf>,
}

impl Walk<'_> {
    fn enter(&mut self, dir: &Path, prefix: &str) -> Result<(), String> {
        let unread = |why: std::io::Error| format!("{}: {why}", dir.display());
        let real = std::fs::canonicalize(dir).map_err(unread)?;
        if !self.entered.insert(real.clone()) {
            return Err(format!(
                "{}: a link leads back to a folder above it",
                dir.display()
            ));
        }
        for entry in std::fs::read_dir(dir).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                return Err(format!("{}: a name that is not UTF-8", dir.display()));
            };
            let relative = format!("{prefix}{name}");
            if !(self.skip)(&relative) {
                self.take(&entry.path(), relative)?;
            }
        }
        self.entered.remove(&real);
        Ok(())
    }

    fn take(&mut self, path: &Path, relative: String) -> Result<(), String> {
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => self.enter(path, &format!("{relative}/")),
            Ok(_) => {
                if self.files.len() >= MOST {
                    return Err(format!("more than {MOST} files below the working folder"));
                }
                let content = (self.hash)(path)
                    .ok_or_else(|| format!("{}: cannot be read", path.display()))?;
                self.files.push((relative, content));
                Ok(())
            }
            // A link that leads nowhere counts by where it points.
            Err(_) => {
                let target =
                    std::fs::read_link(path).map_err(|why| format!("{}: {why}", path.display()))?;
                let target = target.to_string_lossy();
                self.files
                    .push((relative, Sha256::digest(format!("link to {target}")).into()));
                Ok(())
            }
        }
    }
}
