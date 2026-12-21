//! Tell a link that another checkout made to a package's file from a change to the file.
//!
//! A package manager links one stored file into every checkout, and each link moves the file's
//! change time while its bytes stay. So a moved change time alone is no change on a regular file
//! that has other names, when the path still leads to the same file: a scanned tree holds the
//! file, and no folder from the file up to that tree changed. A tree's own place is bound by the
//! identity of the folders above it. A file outside every tree keeps the strict check.
//!
//! Two changes to such a file slip through, because the window knows its start and no earlier
//! state: bytes written in place during the check by a writer that then puts the old write time
//! back, and a new mode, owner or access list that leaves the file readable. An ordinary edit
//! moves the write time. A receipt of the inputs a check names still compares their size, mode
//! and owner.

use super::{Roots, Window};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The scanned trees by their physical paths, which only a moved change time asks for.
pub(crate) struct Trees<'a> {
    roots: &'a Roots,
    physical: OnceLock<Vec<PathBuf>>,
}

impl<'a> Trees<'a> {
    pub(crate) fn of(roots: &'a Roots) -> Self {
        Self {
            roots,
            physical: OnceLock::new(),
        }
    }

    /// Whether a scanned tree holds `folder` and no folder from it up to that tree changed.
    pub(super) fn hold(&self, folder: Option<&Path>, window: &Window) -> bool {
        let physical = |path: &Path| fastgate_base::path::canonical(path).ok();
        let Some(folder) = folder.and_then(physical) else {
            return false;
        };
        let trees = self.physical.get_or_init(|| {
            let trees = self.roots.trees.iter();
            trees.filter_map(|tree| physical(tree)).collect()
        });
        let holds = |tree: &&PathBuf| folder.starts_with(tree);
        let nearest = trees
            .iter()
            .filter(holds)
            .max_by_key(|tree| tree.as_os_str().len());
        nearest.is_some_and(|tree| {
            let mut folders = folder.ancestors().take_while(|at| at.starts_with(tree));
            folders.all(|at| at.symlink_metadata().is_ok_and(|meta| window.still(&meta)))
        })
    }
}
