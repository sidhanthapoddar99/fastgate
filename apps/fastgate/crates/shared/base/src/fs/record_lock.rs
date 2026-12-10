//! A lock on a record that other processes read while the lock is held: a queue ticket, a lease, a
//! home's `VERSION`.
//!
//! On Unix it is the file's `flock`, which never stops a read. On Windows every lock is mandatory
//! for the bytes it covers, so a lock over the content would make every reader fail with "locked a
//! portion of the file". There the lock covers one byte far past any content (see
//! [`windows_rules::RECORD_LOCK_OFFSET`](super::windows_rules::RECORD_LOCK_OFFSET)), taken through
//! a second handle on the same file, checked to be the same file by its identity. Closing that
//! handle releases the lock; Windows may take a moment to do so after a process ends.

#[cfg(windows)]
mod windows;

#[cfg(unix)]
use super::flock::FileLock;
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;

/// A record's lock, held while this value lives.
#[derive(Debug)]
pub struct RecordLock {
    #[cfg(unix)]
    lock: FileLock,
    #[cfg(windows)]
    file: File,
    #[cfg(windows)]
    holder: windows::Holder,
}

impl RecordLock {
    /// Waits for the lock of `file`, the open record at `path`. An error of kind
    /// [`io::ErrorKind::NotFound`] means `path` no longer names `file`: the record was replaced or
    /// removed after it was opened, so the caller opens it again.
    pub fn exclusive(file: File, path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let _ = path;
            Ok(Self {
                lock: FileLock::exclusive(file)?,
            })
        }
        #[cfg(windows)]
        {
            let holder = windows::Holder::wait(&file, path)?;
            Ok(Self { file, holder })
        }
    }

    /// Takes the lock of `file`, the open record at `path`, unless another handle holds it. A
    /// replaced record fails as in [`exclusive`](Self::exclusive).
    pub fn try_exclusive(file: File, path: &Path) -> Result<Self, TryLockError> {
        #[cfg(unix)]
        {
            let _ = path;
            Ok(Self {
                lock: FileLock::try_exclusive(file)?,
            })
        }
        #[cfg(windows)]
        {
            let holder = windows::Holder::try_take(&file, path)?;
            Ok(Self { file, holder })
        }
    }

    pub fn file(&self) -> &File {
        #[cfg(unix)]
        {
            self.lock.file()
        }
        #[cfg(windows)]
        {
            &self.file
        }
    }

    /// Releases the lock and gives the file back.
    pub fn unlock(self) -> io::Result<File> {
        #[cfg(unix)]
        {
            self.lock.unlock()
        }
        #[cfg(windows)]
        {
            let Self { file, holder } = self;
            drop(holder);
            Ok(file)
        }
    }
}

/// Why reading a record's lock failed.
#[derive(Debug)]
pub enum ProbeFault {
    /// The lock could not be tried.
    Lock(io::Error),
    /// The lock was taken for the look and could not be given back.
    Unlock(io::Error),
}

/// Whether another handle holds the lock of the open record `file` at `path`. Reading it takes
/// the lock for a moment, shared on Unix, so two readers never mistake each other for a holder.
pub fn held_by_another(file: &File, path: &Path) -> Result<bool, ProbeFault> {
    #[cfg(unix)]
    {
        let _ = path;
        match file.try_lock_shared() {
            Ok(()) => file.unlock().map(|()| false).map_err(ProbeFault::Unlock),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(e)) => Err(ProbeFault::Lock(e)),
        }
    }
    #[cfg(windows)]
    {
        windows::held_by_another(file, path).map_err(ProbeFault::Lock)
    }
}
