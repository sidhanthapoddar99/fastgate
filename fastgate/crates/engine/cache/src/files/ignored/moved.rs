//! Which ignored files changed.

use super::output::named;
use super::{Digests, Ignored};
use crate::files::stamp::Stamp;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

impl Ignored {
    /// The first path that `keep` keeps and that changed at or after the time `since`: a file, or
    /// else a folder, whose time says when it lost a name.
    pub fn changed_since(
        &self,
        root: &Path,
        since: (i64, i64),
        keep: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        // A folder's time moves with each name in it, so a file says more.
        let files = self.files.keys().filter(|path| !path.ends_with('/'));
        let mut paths = files.chain(self.installed.keys()).chain(&self.folders);
        let changed = |path: &&String| {
            if !keep(Path::new(path.as_str())) {
                return false;
            }
            let stamp = Stamp::at(&root.join(path)).ok().flatten();
            stamp.is_some_and(|(_, stamp)| stamp.newest() >= since)
        };
        paths.find(changed).map(PathBuf::from)
    }

    /// The folders of declared reads whose stamp is another one in the later look `now`, or that
    /// only one of the two looks has.
    pub(crate) fn moved_read_parents<'a>(
        &'a self,
        now: &'a Self,
    ) -> impl Iterator<Item = &'a Path> {
        let (was, is) = (&self.read_parents, &now.read_parents);
        let moved = was
            .iter()
            .filter(|(name, stamp)| is.get(*name) != Some(*stamp));
        let new = is.iter().filter(|(name, _)| !was.contains_key(*name));
        moved.chain(new).map(|(name, _)| Path::new(name))
    }

    pub(crate) fn declared_read(&self, path: &Path) -> bool {
        self.reads.as_ref().is_none_or(|(project, reads)| {
            path.strip_prefix(project)
                .is_ok_and(|own| reads.includes(own))
        })
    }

    /// New ignored files and empty folders are outputs of this invocation.
    /// Installation records and existing inputs must still match.
    pub fn appeared(&self, now: &Self, path: &Path) -> bool {
        path.to_str().is_some_and(|name| {
            now.files.contains_key(name)
                && !self.files.contains_key(name)
                && !self.installed.contains_key(name)
                && !now.installed.contains_key(name)
        })
    }

    /// Whether this look found `path`: a file, an installation record or a revision.
    pub fn held(&self, path: &Path) -> bool {
        let maps = [&self.files, &self.installed, &self.revisions];
        path.to_str()
            .is_some_and(|name| maps.iter().any(|map| map.contains_key(name)))
    }

    /// Whether the file at `path` holds in the later look `now` what it held.
    pub fn same(&self, now: &Self, path: &Path) -> bool {
        path.to_str().is_some_and(|name| {
            self.files.contains_key(name)
                && self.files.get(name) == now.files.get(name)
                && self.installed.get(name) == now.installed.get(name)
        })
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

    /// Returns repo-relative paths of counted ignored entries whose on-disk state moved since this
    /// look was taken (using the exact `revisions` stamp computed when building `Ignored`, so
    /// unchanged files need only `lstat` and named-only folders check existence).
    pub(crate) fn moved_counted_since(&self, root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        for path in self.files.keys() {
            let full = root.join(path);
            if !self.answers_for(Path::new(path)) {
                if !full.exists() {
                    out.push(path.clone());
                }
                continue;
            }
            let Some(expected) = self.revisions.get(path) else {
                continue;
            };
            let now = current_revision(&full);
            if now.as_ref() != Some(expected) {
                out.push(path.clone());
            }
        }
        out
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

fn current_revision(path: &Path) -> Option<[u8; 32]> {
    let (meta, stamp) = Stamp::at(path).ok()??;
    let mut numbers = Vec::with_capacity(16);
    numbers.extend_from_slice(&stamp.numbers());
    if meta.file_type().is_symlink() {
        let (_, behind) = Stamp::behind(path).ok()??;
        numbers.extend_from_slice(&behind.numbers());
    }
    let bytes: Vec<u8> = numbers.into_iter().flat_map(u64::to_le_bytes).collect();
    Some(crate::files::stamp::sealed(&[&bytes]))
}
