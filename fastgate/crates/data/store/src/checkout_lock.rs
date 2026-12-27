//! The checkout lock in a Git folder: standalone runs share it, and a gate holds it exclusively.

#[cfg(target_os = "linux")]
mod enclosing;

use fastgate_base::fs::flock::{FileLock, open_private_lock};
use std::{
    io,
    path::{Path, PathBuf},
};

/// The checkout lock's name in its Git folder.
const LOCK: &str = "fastgate-checkout.lock";

/// The checkout lock's file in the Git folder `git_dir`.
pub fn path(git_dir: &Path) -> PathBuf {
    git_dir.join(LOCK)
}

/// The checkout lock a gate takes. Returns `WouldBlock` when another process holds it.
pub fn exclusive(git_dir: &Path) -> io::Result<FileLock> {
    open_lock(&git_dir.join(LOCK), true, false)
}

/// The checkout lock, held alone, for a command that changes the checkout's files. When a run or a
/// gate uses the checkout, `waiting` is called once and this waits for them to end.
pub fn exclusive_waiting(git_dir: &Path, waiting: impl FnOnce()) -> io::Result<FileLock> {
    let path = path(git_dir);
    match open_lock(&path, true, false) {
        Err(why) if why.kind() == io::ErrorKind::WouldBlock => {
            waiting();
            open_lock(&path, true, true)
        }
        taken => taken,
    }
}

/// A standalone run's share of the checkout.
pub enum Hold {
    Shared {
        _lock: FileLock,
    },
    /// A process this run runs inside holds the checkout exclusively.
    #[cfg(target_os = "linux")]
    Enclosed,
}

/// The checkout lock could not be taken or read.
#[derive(Debug)]
pub struct Unlockable {
    pub path: PathBuf,
    pub error: io::Error,
    /// Only who holds the lock could not be told, which the next run can tell.
    pub passing: bool,
}

/// Shares the checkout with other standalone runs. When a gate holds it, and no process this one
/// runs inside is that holder, `waiting` is called once and the share waits for the gate to end.
pub fn share(git_dir: &Path, waiting: impl FnOnce()) -> Result<Hold, Unlockable> {
    let path = git_dir.join(LOCK);
    let unlockable = |error| Unlockable {
        path: path.clone(),
        error,
        passing: false,
    };
    match open_lock(&path, false, false) {
        Ok(lock) => return Ok(Hold::Shared { _lock: lock }),
        Err(why) if why.kind() == io::ErrorKind::WouldBlock => {}
        Err(why) => return Err(unlockable(why)),
    }
    #[cfg(target_os = "linux")]
    if enclosing::holds(&path).map_err(|error| Unlockable {
        passing: true,
        ..unlockable(error)
    })? {
        return Ok(Hold::Enclosed);
    }
    waiting();
    open_lock(&path, false, true)
        .map(|lock| Hold::Shared { _lock: lock })
        .map_err(unlockable)
}

/// Without `wait`, return `WouldBlock` when another process holds this lock.
fn open_lock(path: &Path, exclusive: bool, wait: bool) -> io::Result<FileLock> {
    let file = open_private_lock(path, "the checkout lock is not a regular file")?;
    match (exclusive, wait) {
        (true, false) => FileLock::try_exclusive(file).map_err(io::Error::from),
        (true, true) => FileLock::exclusive_or_stop(file),
        (false, false) => {
            file.try_lock_shared().map_err(io::Error::from)?;
            Ok(FileLock::from_locked(file))
        }
        (false, true) => {
            file.lock_shared()?;
            Ok(FileLock::from_locked(file))
        }
    }
}
