//! Tell a link that another checkout made to a package's file from a change to the file.
//!
//! A package manager links one stored file into every checkout, and each link moves the file's
//! change time while its bytes stay. So a moved change time alone is no change on a regular file
//! that has other names, when the path still leads to the same file: a scanned tree holds the
//! file, and no folder from the file up to that tree changed. The same holds for the folder of each
//! link on the way. A tree's own place is bound by the identity of the folders above it. A path
//! that leaves every tree keeps the strict check.
//!
//! Two changes to such a file slip through, because the window knows its start and no earlier
//! state: bytes written in place during the check by a writer that then puts the old write time
//! back, and a new mode, owner or access list that leaves the file readable. An ordinary edit
//! moves the write time. A receipt of the inputs a check names still compares their size, mode
//! and owner.

use super::{Roots, Window};
use crate::inputs::receipt::{MAX_LINKS, parts};
use fastgate_base::fs::inspect;
use std::collections::VecDeque;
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

    /// Whether `path` led to one file, `end` when it is given, all through the window: a scanned tree holds the folder
    /// of every link on the way and of `end`, and none of those folders, nor one between them and
    /// their tree, changed. The folder that `path` itself names is taken as it stands, because the
    /// caller reached it by its physical path or bound it by its identity.
    pub(super) fn lead(&self, path: &Path, end: Option<&Path>, window: &Window) -> bool {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        let Some(mut at) = physical(parent) else {
            return false;
        };
        let mut remaining = VecDeque::from([name.to_owned()]);
        let mut links = 0;
        while let Some(part) = remaining.pop_front() {
            if part == ".." {
                at.pop();
                continue;
            }
            at.push(part);
            let Ok(meta) = at.symlink_metadata() else {
                return false;
            };
            if !meta.is_symlink() {
                continue;
            }
            links += 1;
            let Ok(target) = at.read_link() else {
                return false;
            };
            at.pop();
            if links > MAX_LINKS || !self.hold(&at, window) {
                return false;
            }
            if target.is_absolute() {
                let Ok((root, _)) = inspect::split_absolute(&target) else {
                    return false;
                };
                at = root.to_path_buf();
            }
            for part in parts(&target).rev() {
                remaining.push_front(part);
            }
        }
        end.is_none_or(|end| at == end)
            && at.parent().is_some_and(|folder| self.hold(folder, window))
    }

    /// Whether a scanned tree holds the physical `folder` and no folder from it up to that tree
    /// changed.
    pub(super) fn hold(&self, folder: &Path, window: &Window) -> bool {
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

fn physical(path: &Path) -> Option<PathBuf> {
    fastgate_base::path::canonical(path).ok()
}
