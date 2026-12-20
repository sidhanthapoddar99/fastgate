//! A temporary input need not appear in either file inventory.
//! Its parent's revision still records the creation and removal.

use super::{Digests, Entries, Files, Kind, Stop, Walk, missing_parent, refused, slashes};
use crate::files::stamp::Stamp;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

impl Walk<'_> {
    pub(super) fn record_parent(&self, parents: &mut Digests, name: &str) -> Result<(), Stop> {
        self.check_time(name)?;
        if fastgate_base::forbidden(Path::new(name)) || Path::new(name).starts_with(".git") {
            return Err(refused(name, "cannot verify a protected read folder"));
        }
        // Swapping a subtree and restoring it can leave the immediate
        // parent untouched. Each previously seen route is complete.
        for dir in Path::new(name).ancestors() {
            // The checkout itself is the fixed anchor. A new top-level
            // output only matters here if this read can match at the root.
            // Shared preparation separately observes the checkout root.
            if dir.as_os_str().is_empty() && !name.is_empty() {
                break;
            }
            let name = dir
                .to_str()
                .ok_or_else(|| refused(name, "has an invalid read folder"))?;
            if parents.contains_key(name) {
                break;
            }
            let revision = Stamp::revision(&self.look.root.join(name))
                .ok_or_else(|| refused(name, "has no verifiable folder revision"))?;
            parents.insert(name.to_owned(), revision);
        }
        Ok(())
    }

    pub(super) fn tree_parents(
        &self,
        files: &Files,
        entries: &Entries,
        roots: &BTreeSet<PathBuf>,
        parents: &mut Digests,
    ) -> Result<(), Stop> {
        for root in roots {
            let path = slashes(root).ok_or_else(|| refused(".", "has an invalid read pattern"))?;
            if let Err(err) = self.record_parent(parents, &path) {
                let existing = missing_parent(&self.look.root, root).ok_or(err)?;
                self.record_parent(parents, &existing)?;
            }
        }
        let candidate =
            |dir: &Path| dir.ancestors().any(|d| roots.contains(d)) && self.globs.read_folder(dir);
        for name in &self.cover.listed {
            self.check_time(name)?;
            if candidate(Path::new(name)) {
                self.record_parent(parents, name)?;
            }
        }
        let mut dirs = self.listed_parents(files, entries, roots)?;
        let enter = |p: &Path| candidate(p) || roots.iter().any(|base| base.starts_with(p));
        crate::files::preparation::untracked_folders(
            files,
            entries,
            self.look.until,
            enter,
            &mut dirs,
        )
        .map_err(|_| refused(".", "could not verify the folders of a declared read"))?;
        for dir in dirs {
            self.check_time(".")?;
            if candidate(&dir) {
                let name =
                    slashes(&dir).ok_or_else(|| refused(".", "has an invalid read folder"))?;
                self.record_parent(parents, &name)?;
            }
        }
        Ok(())
    }

    // Git can list just a nonmatching sibling. Use the sorted checkout
    // inventory below each distinct literal prefix, before filtering files.
    fn listed_parents(
        &self,
        files: &Files,
        entries: &Entries,
        roots: &BTreeSet<PathBuf>,
    ) -> Result<BTreeSet<PathBuf>, Stop> {
        let mut dirs = BTreeSet::new();
        let mut add = |name: &str| -> Result<(), Stop> {
            self.check_time(name)?;
            for parent in Path::new(name).ancestors().skip(1) {
                if roots.contains(parent) || dirs.contains(parent) {
                    break;
                }
                dirs.insert(parent.to_owned());
            }
            Ok(())
        };
        let paths = &files.table.paths;
        for root in roots {
            if root.ancestors().skip(1).any(|d| roots.contains(d)) {
                continue;
            }
            let mut prefix =
                slashes(root).ok_or_else(|| refused(".", "has an invalid read pattern"))?;
            if !prefix.is_empty() && !prefix.ends_with('/') {
                prefix.push('/');
            }
            let start = paths.partition_point(|p| p < &prefix);
            for (offset, name) in paths[start..]
                .iter()
                .enumerate()
                .take_while(|(_, p)| p.starts_with(&prefix))
            {
                if files.table.seen[start + offset].is_none_or(|r| r.kind != Kind::Absent) {
                    add(name)?;
                }
            }
        }
        for (name, _) in entries.iter() {
            self.check_time(name)?;
            if Path::new(name).ancestors().any(|d| roots.contains(d)) {
                add(name)?;
            }
        }
        Ok(dirs)
    }
}
