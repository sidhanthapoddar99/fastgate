//! Which ignored files changed, and the name that leaves them out of the key.

use super::output::named;
use super::{Digests, Ignored, name};
use crate::files::stamp::Stamp;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

impl Ignored {
    /// The first path that changed at or after the time `since`: a file, or else a folder, whose
    /// time says when it lost a name.
    pub fn changed_since(&self, root: &Path, since: (i64, i64)) -> Option<PathBuf> {
        // A folder's time moves with each name in it, so a file says more.
        let files = self.files.keys().filter(|path| !path.ends_with('/'));
        let mut paths = files.chain(self.installed.keys()).chain(&self.folders);
        let changed = |path: &&String| {
            let stamp = Stamp::at(&root.join(path)).ok().flatten();
            stamp.is_some_and(|(_, stamp)| stamp.newest() >= since)
        };
        paths.find(changed).map(PathBuf::from)
    }

    /// The ignored folder that `path` lies in, or else `path`.
    pub fn place(&self, path: &Path) -> PathBuf {
        let mut folders = self.folders.iter();
        let folder = folders.find(|folder| path.starts_with(folder));
        folder.map_or_else(|| path.to_owned(), PathBuf::from)
    }

    /// The name that `[cache] exclude` takes to leave `path` out: that of its ignored folder.
    pub fn line(&self, path: &Path) -> String {
        name(&self.place(path).to_string_lossy()).to_owned()
    }

    /// Whether the file at `path` holds in the later look `now` what it held.
    pub fn same(&self, now: &Self, path: &Path) -> bool {
        let held = path.to_str().and_then(|path| self.files.get(path));
        held.is_some() && held == path.to_str().and_then(|path| now.files.get(path))
    }

    /// Whether `path` counts by its content, or lies in a folder that counts by what was installed
    /// there. In any other folder a file that does not count by itself does not count at all.
    pub fn answers_for(&self, path: &Path) -> bool {
        let file = path.to_str().and_then(|path| self.files.get(path));
        match file {
            Some(digest) => *digest != named(),
            None => self.packages.iter().any(|folder| path.starts_with(folder)),
        }
    }

    /// The paths that a later look at the same checkout found otherwise, also where the content is
    /// what it was: a file that another program changed and put back was not the same throughout.
    pub fn moved(&self, now: &Self) -> Vec<PathBuf> {
        let mut changed = moved(&self.installed, &now.installed);
        changed.append(&mut moved(&self.files, &now.files));
        changed.append(&mut moved(&self.revisions, &now.revisions));
        changed.into_iter().map(PathBuf::from).collect()
    }
}

fn moved<'a>(was: &'a Digests, now: &'a Digests) -> BTreeSet<&'a String> {
    let paths = was.keys().chain(now.keys());
    paths
        .filter(|path| was.get(*path) != now.get(*path))
        .collect()
}
