//! Whether two looks across the steps hold the same inputs, when a folder's stamp moved only
//! through an entry the pass does not count.

use super::Preparation;
use fastgate_base::fs::file;
use std::ops::Bound;
use std::path::Path;

impl Preparation {
    /// Whether `after` holds what this look held: the same file rows and folders, and each folder
    /// whose stamp moved explained by an entry the pass does not count that changed after this
    /// look, such as a log file another target wrote.
    pub fn settled(&self, after: &Self) -> bool {
        self.files == after.files
            && self.directories.len() == after.directories.len()
            && self.directories.iter().all(|(name, stamp)| {
                after
                    .directories
                    .get(name)
                    .is_some_and(|now| now == stamp || self.moved_uncounted(after, name))
            })
    }

    /// Whether folder `name` holds an entry `after` does not count that changed after this look.
    /// A counted entry made and removed in the same folder meanwhile hides behind it, because a
    /// stamp cannot tell the two apart; that needs both in one folder within one look's window.
    pub(super) fn moved_uncounted(&self, after: &Self, name: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(self.root.join(name)) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let path = name.join(entry.file_name());
            !after.counts(&path)
                && entry
                    .path()
                    .symlink_metadata()
                    .ok()
                    .and_then(|meta| file::changed(&meta))
                    .is_some_and(|at| at >= self.looked)
        })
    }

    /// Whether the pass counts `path`: a row, a folder it compares, or a folder above a row.
    fn counts(&self, path: &Path) -> bool {
        self.directories.contains_key(path)
            || self
                .files
                .range::<Path, _>((Bound::Included(path), Bound::Unbounded))
                .next()
                .is_some_and(|(name, _)| name.starts_with(path))
    }
}
