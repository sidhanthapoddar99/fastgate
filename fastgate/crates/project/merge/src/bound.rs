//! What a landing's folders were when it found them. A wait can last minutes, and a folder
//! replaced at the same path in that time holds another repository, so each wait and each write
//! checks the folders are still the ones found.

use crate::resolve::refuse;
use fastgate_base::fs::file::{FileId, id_following, id_from_file};
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::codes::git as code;
use std::path::{Path, PathBuf};

/// The identity of the folder or file at `path`.
pub(crate) fn id(path: &Path) -> fastgate_diag::Result<FileId> {
    id_following(path).map_err(|why| {
        refuse(
            &code::GIT_FAILED,
            format!("{} could not be read ({why})", path.display()),
        )
    })
}

/// Refuses unless the folder at `path` is still `was`.
pub(crate) fn same(path: &Path, was: FileId) -> fastgate_diag::Result<()> {
    if id(path).ok() == Some(was) {
        return Ok(());
    }
    Err(replaced(path))
}

/// Refuses unless `lock` is still the file at `path`: a lock held on a file that was moved away
/// keeps no one out.
pub(crate) fn holds(lock: &FileLock, path: &Path) -> fastgate_diag::Result<()> {
    let held = id_from_file(lock.file()).ok();
    if held.is_some() && id_following(path).ok() == held {
        return Ok(());
    }
    Err(replaced(path))
}

/// A checkout lock and the path it was taken at.
pub(crate) struct Held {
    pub(crate) lock: FileLock,
    pub(crate) path: PathBuf,
}

impl Held {
    /// Refuses unless the lock is still the file at its path.
    pub(crate) fn check(&self) -> fastgate_diag::Result<()> {
        holds(&self.lock, &self.path)
    }
}

fn replaced(path: &Path) -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::MERGE_TARGET_MOVED,
        format!(
            "{} was replaced while the merge ran, so the merge wrote nothing there",
            path.display()
        ),
    )
}
