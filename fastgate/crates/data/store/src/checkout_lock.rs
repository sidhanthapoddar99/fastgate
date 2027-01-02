//! The checkout lock in a Git folder: runs of one kind of check share it, and a run of several holds
//! it alone.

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

/// The checkout lock, held alone. Returns `WouldBlock` when another process holds it.
pub fn exclusive(git_dir: &Path) -> io::Result<FileLock> {
    open_lock(&git_dir.join(LOCK), true, false)
}

/// The checkout lock, held alone, for a command that changes the checkout's files. When a run uses
/// the checkout, `waiting` is called once and this waits for it to end.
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

/// A run's hold of the checkout.
pub enum Hold {
    Taken {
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

/// How a run wants the checkout.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// Beside other runs that share it.
    Shared,
    /// Without another run, whose tests could write the files that this one checks.
    Alone,
}

/// Takes the checkout for a run. When another run is in the way, and no process this one runs inside
/// holds the checkout alone, `waiting` is called once and this waits for the other run to end.
pub fn take(git_dir: &Path, how: Use, waiting: impl FnOnce()) -> Result<Hold, Unlockable> {
    let (path, alone) = (git_dir.join(LOCK), how == Use::Alone);
    let unlockable = |error| Unlockable {
        path: path.clone(),
        error,
        passing: false,
    };
    match open_lock(&path, alone, false) {
        Ok(lock) => return Ok(Hold::Taken { _lock: lock }),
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
    open_lock(&path, alone, true)
        .map(|lock| Hold::Taken { _lock: lock })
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
