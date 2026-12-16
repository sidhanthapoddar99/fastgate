//! The folders that a target's links lead to. A test opens the files behind a link to a folder as
//! if they lay where the link is, so the files Git lists in that folder count for every target
//! whose tests reach the link, whatever its boundary's filters leave out, docs included. The link's
//! own text counts too, so a link that leads elsewhere changes the key though neither folder did.
//!
//! The rows come from the checkout's listing, so nothing is walked. A folder that Git ignores holds
//! no listed file: the walk of the ignored folders stands for it, where an output, a cache or an
//! installed package keeps its own evidence.

use super::Whole;
use crate::Unkeyable;
use crate::declared::stamps::from_project;
use crate::input::{InputKind, InputStamp};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Whole {
    /// The stamps of each listed link that `reaches` holds and of the files Git lists behind every
    /// link it holds, placed by their path from the project's folder `prefix`. A path that nothing
    /// can stand for, such as a repository of its own behind a link, leaves the target no key.
    pub(super) fn linked(
        &mut self,
        reaches: &dyn Fn(&Path) -> bool,
        prefix: &Path,
    ) -> Result<Vec<InputStamp>, Unkeyable> {
        let listed = self.links.iter().filter(|(link, _)| reaches(link));
        let listed: Vec<_> = listed.cloned().collect();
        let ignored = self.ignored.links.iter().filter(|(link, _)| reaches(link));
        let mut folders: Vec<PathBuf> = ignored.map(|(_, folder)| folder.clone()).collect();
        let mut stamps = Vec::new();
        for (link, folder) in listed {
            stamps.extend(self.stamp(&link, prefix)?);
            folders.push(folder);
        }
        folders.sort_unstable();
        // A folder inside another one that counts adds nothing.
        folders.dedup_by(|inner, outer| inner.starts_with(outer));
        let files = Arc::clone(&self.kept.files);
        for folder in &folders {
            for path in files.listed_under(folder) {
                stamps.extend(self.stamp(Path::new(path), prefix)?);
            }
        }
        self.behind = folders;
        Ok(stamps)
    }

    /// The stamp of the listed path `inside`, relative to the checkout's top, also of one that a
    /// look over some folders did not read.
    fn stamp(&self, inside: &Path, prefix: &Path) -> Result<Option<InputStamp>, Unkeyable> {
        let files = &self.kept.files;
        let stamp = files.stamp(inside, InputKind::Content, Some(self.until))?;
        Ok(stamp.map(|stamp| from_project(stamp, inside, prefix)))
    }

    /// The folders of the checkout, relative to its top, under which this target counts the files
    /// Git lists because a link that its tests reach leads there. Empty for a target whose key
    /// holds every listed file anyway.
    pub fn linked_folders(&self) -> &[PathBuf] {
        &self.behind
    }
}
