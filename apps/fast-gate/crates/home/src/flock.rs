//! Release an advisory file lock when its owner is done, even while another descriptor is open.

use std::fs::{File, TryLockError};
use std::io;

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
