//! The names of the files in a graph's folder, and its locks.
//!
//! | File | What it is |
//! |---|---|
//! | `1-<n>.log` | the log. Of those that are in use the one with the highest number counts, and its head names the packed files |
//! | `1-<n>.pack` | a packed file |
//! | `1-write`, `1-sync`, `1-fold` | locks |
//!
//! The 1 is the number of the format. Another format has other files, so two versions of the
//! program can work side by side.

use crate::Answer;
use crate::format::disk::{list, trouble};
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use std::path::{Path, PathBuf};

const FORMAT: &str = "1-";

#[derive(Clone, Copy)]
pub(crate) enum Lock {
    /// Held for the write of one frame.
    Write,
    /// Held for one sync, which serves all who wait for it.
    Sync,
    /// Held for a whole fold.
    Fold,
}

impl Lock {
    fn path(self, folder: &Path) -> PathBuf {
        folder.join(match self {
            Self::Write => "1-write",
            Self::Sync => "1-sync",
            Self::Fold => "1-fold",
        })
    }

    /// Waits for the lock. The system frees it when its holder dies.
    pub(crate) fn wait(self, folder: &Path) -> Answer<FileLock> {
        let path = self.path(folder);
        let lock = open_lock_file(&path).and_then(FileLock::exclusive);
        lock.map_err(trouble(&path, "locked"))
    }

    pub(crate) fn take_if_free(self, folder: &Path) -> Answer<Option<FileLock>> {
        let path = self.path(folder);
        let file = open_lock_file(&path).map_err(trouble(&path, "locked"))?;
        match FileLock::try_exclusive(file) {
            Ok(lock) => Ok(Some(lock)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(why)) => Err(trouble(&path, "locked")(why)),
        }
    }
}

pub(crate) fn log_path(folder: &Path, number: u32) -> PathBuf {
    folder.join(format!("{FORMAT}{number:08}.log"))
}

pub(crate) fn pack_path(folder: &Path, number: u32) -> PathBuf {
    folder.join(format!("{FORMAT}{number:08}.pack"))
}

/// A file of this format in the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Member {
    Log(u32),
    Pack(u32),
}

/// The files of this format, without its locks: the logs and then the packed files, each by number.
pub(crate) fn members(folder: &Path) -> Answer<Vec<(Member, PathBuf)>> {
    let mut members = Vec::new();
    for path in list(folder)? {
        let name = path.file_name().and_then(|n| n.to_str());
        let parts = name.and_then(|n| n.strip_prefix(FORMAT)?.split_once('.'));
        match parts.map(|(number, kind)| (kind, number.parse())) {
            Some(("log", Ok(number))) => members.push((Member::Log(number), path)),
            Some(("pack", Ok(number))) => members.push((Member::Pack(number), path)),
            _ => {}
        }
    }
    members.sort_unstable();
    Ok(members)
}
