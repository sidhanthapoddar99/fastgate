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

/// Whether another handle holds the lock of the open record `file`. The answer is about the file
/// that was opened, even when its name was replaced since, so a reader judges the bytes it read
/// by the lock of the same file. Reading it takes a shared lock for a moment through `file`
/// itself, so two readers never mistake each other for a holder; for that moment a holder's own
/// try to take the lock fails, as it does against any reader.
///
/// On Windows that shared lock covers the whole file, the far byte a holder locks included, so it
/// fails exactly while a holder has it. A shared lock stops no reader; it would stop a write
/// through another handle for that moment, and a record is never written in place: it is
/// replaced whole.
pub fn held_by_another(file: &File) -> Result<bool, ProbeFault> {
    match file.try_lock_shared() {
        Ok(()) => file.unlock().map(|()| false).map_err(ProbeFault::Unlock),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(ProbeFault::Lock(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The probe judges the file that was opened, even once its name names another file, and a
    /// second reader that is probing at the same moment is never taken for a holder.
    #[test]
    fn a_probe_answers_for_the_opened_file_and_never_sees_another_probe_as_a_holder() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("record");
        std::fs::write(&path, b"old").expect("write");
        let read = File::open(&path).expect("the reader's open");
        let lock = RecordLock::exclusive(File::open(&path).expect("open"), &path).expect("lock");
        assert!(held_by_another(&read).expect("probe"), "held");

        let next = dir.path().join("next");
        std::fs::write(&next, b"new").expect("write");
        std::fs::rename(&next, &path).expect("replace");
        assert!(
            held_by_another(&read).expect("probe after the replace"),
            "the opened file is still held, whatever its name names now"
        );
        let fresh = File::open(&path).expect("open the new file");
        assert!(
            !held_by_another(&fresh).expect("probe"),
            "the new file is not"
        );
        drop(lock);
        assert!(!held_by_another(&read).expect("probe"), "released");

        // Another reader in the middle of its own probe holds the lock shared.
        let other = File::open(&path).expect("another reader");
        other.try_lock_shared().expect("its probe");
        assert!(
            !held_by_another(&fresh).expect("probe"),
            "a probing reader is no holder"
        );
        other.unlock().expect("its probe ends");
    }
}
