//! Which ignored files changed, and the name that leaves them out of the key.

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

    /// The name that `[cache] exclude` takes to leave `path` out: that of its ignored folder.
    pub fn line(&self, path: &Path) -> String {
        let mut folders = self.folders.iter();
        let folder = folders.find(|folder| path.starts_with(folder));
        let shown = path.to_string_lossy();
        name(folder.map_or(&shown, |folder| folder)).to_owned()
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
