//! Release an advisory file lock when its owner is done, even while another descriptor is open.

use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;

/// Opens the lock file at `path` for locking, made if missing and never truncated, without
/// following a link at its last name. Nobody reads its bytes, so a whole-file lock on it never
/// stops a reader.
pub fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
        options.open(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let file = options
            .custom_flags(super::windows_rules::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if !super::windows_rules::plain_file(file.metadata()?.file_attributes()) {
            return Err(io::Error::other("a lock must be a plain file"));
        }
        Ok(file)
    }
}

/// Opens the lock file at `path` for reading and writing, made if missing and never truncated,
/// without following a link at its last name and, on Unix, without blocking, so a pipe planted at
/// that name fails at once instead of stalling the caller.
pub fn open_lock_file_nonblocking(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
    }
    #[cfg(windows)]
    {
        open_lock_file(path)
    }
}

#[derive(Debug)]
pub struct FileLock(Option<File>);

impl FileLock {
    pub fn exclusive(file: File) -> io::Result<Self> {
        file.lock()?;
        Ok(Self::from_locked(file))
    }

    pub fn try_exclusive(file: File) -> Result<Self, TryLockError> {
        file.try_lock()?;
        Ok(Self::from_locked(file))
    }

    /// Take responsibility for releasing a flock already held by this file description.
    pub fn from_locked(file: File) -> Self {
        Self(Some(file))
    }

    pub fn file(&self) -> &File {
        self.0.as_ref().expect("the guard holds the locked file")
    }

    pub fn unlock(mut self) -> io::Result<File> {
        let file = self.0.take().expect("the guard holds the locked file");
        file.unlock()?;
        Ok(file)
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for FileLock {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.file().as_fd()
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            // Fork can keep a copy of the open file description until exec.
            let _ = file.unlock();
        }
    }
}
