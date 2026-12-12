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

/// The file whose lock is the lock of the folder `dir` itself. On Unix it is the folder's own held
/// descriptor. Windows refuses a lock on a folder's handle, so there it is the file named
/// [`FOLDER_LOCK_NAME`](super::windows_rules::FOLDER_LOCK_NAME) inside the folder, which no one can
/// remove or replace while any holder has it open.
pub fn folder_lock_file(dir: super::dir::Dir) -> io::Result<File> {
    #[cfg(unix)]
    {
        Ok(dir.into_file())
    }
    #[cfg(windows)]
    {
        use super::windows_rules as rules;
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(rules::PINNED_DIR_SHARE)
            .custom_flags(rules::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir.path().join(rules::FOLDER_LOCK_NAME))?;
        if !rules::plain_file(file.metadata()?.file_attributes()) {
            return Err(io::Error::other("a lock must be a plain file"));
        }
        Ok(file)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::dir::Dir;

    /// A folder's lock is exclusive between two holders, and on Windows, where it is a file in the
    /// folder, that file cannot be removed while it is held.
    #[test]
    fn a_folder_lock_is_exclusive_and_its_file_stays_while_held() {
        let dir = tempfile::tempdir().expect("a folder");
        let open = || folder_lock_file(Dir::open(dir.path()).expect("pinned")).expect("lock file");
        let held = FileLock::try_exclusive(open()).expect("the first holder locks it");
        assert!(matches!(
            FileLock::try_exclusive(open()),
            Err(TryLockError::WouldBlock)
        ));
        #[cfg(windows)]
        assert!(
            std::fs::remove_file(
                dir.path()
                    .join(super::super::windows_rules::FOLDER_LOCK_NAME)
            )
            .is_err(),
            "the held lock file cannot be removed"
        );
        held.unlock().expect("released");
        FileLock::try_exclusive(open()).expect("free again");
    }
}
