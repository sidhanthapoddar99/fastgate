//! The entries a scan window leaves out: the names the project lists in `[cache] exclude`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// A file, folder or link below the checkout whose name the project lists is left out of the
/// scan, as it is left out of every key, so a folder no check reads, such as a database volume,
/// may change or close while the check runs. A path Git tracks still counts: an entry that Git
/// tracks, or tracks something below, is scanned whole. Only an entry met while listing a folder
/// is left out; a root the check names, or a link's target, is scanned as before.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct LeftOut {
    root: PathBuf,
    names: BTreeSet<String>,
    /// Each path below `root` with a listed name that Git tracks, or tracks something below.
    kept: BTreeSet<PathBuf>,
}

impl LeftOut {
    /// `names` below the checkout at `root`, where Git tracks the `tracked` paths, each relative
    /// to `root` with `/` between its parts.
    pub fn new(root: &Path, names: BTreeSet<String>, tracked: &[String]) -> io::Result<Self> {
        let root = fastgate_base::path::canonical(root)?;
        let mut kept = BTreeSet::new();
        for path in tracked.iter().filter(|_| !names.is_empty()) {
            let mut at = root.clone();
            for part in path.split('/') {
                at.push(part);
                if names.contains(part) {
                    kept.insert(at.clone());
                }
            }
        }
        Ok(Self { root, names, kept })
    }

    /// Whether the scan leaves out `path`, an entry it met while listing a folder.
    pub(super) fn leaves_out(&self, path: &Path) -> bool {
        let named = |name: &OsStr| name.to_str().is_some_and(|name| self.names.contains(name));
        path.file_name().is_some_and(named)
            && path.starts_with(&self.root)
            && !self.kept.contains(path)
    }
}
