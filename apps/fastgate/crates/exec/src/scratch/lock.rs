//! The locks scratch runs under: one per root, which serializes placing claims and sweeping, and
//! one per run folder, which its owner holds while it uses the folder.

use super::runtime::outside_account;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) const ROOT_LOCK: &str = ".sweep-lock";

/// The scratch root's exclusive lock. A claim marker and its `.placing-` file are written only
/// while it is held, so a sweep that holds it knows no placement is under way: a `.placing-` file
/// it finds was left by a writer that is gone.
pub(in crate::scratch) struct RootLock {
    pub(super) root: PathBuf,
    /// The device and inode of the folder the lock file was opened in.
    identity: (u64, u64),
    _lock: ScratchLock,
}

impl RootLock {
    /// Opens the root without reading it, then the lock file inside that same folder, so the
    /// identity kept is the folder the lock belongs to even if the path is replaced meanwhile.
    pub(super) fn take(root: &Path) -> io::Result<Self> {
        Self::take_with(root, LockWait::Block)
    }

    pub(super) fn try_take(root: &Path) -> io::Result<Self> {
        Self::take_with(root, LockWait::Try)
    }

    fn take_with(root: &Path, how: LockWait) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags};
        outside_account(root)?;
        let dir = File::from(rustix::fs::open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let meta = dir.metadata()?;
        let file = rustix::fs::openat(
            &dir,
            ROOT_LOCK,
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        Ok(Self {
            root: root.to_path_buf(),
            identity: (meta.dev(), meta.ino()),
            _lock: ScratchLock::take(File::from(file), how)?,
        })
    }

    /// An error unless `root` is this lock's path and still names the folder the lock was taken
    /// in, so the proof cannot be borrowed from another root or from a folder that replaced it.
    pub(super) fn covers(&self, root: &Path) -> io::Result<()> {
        let meta = root.symlink_metadata()?;
        if self.root == root && (meta.dev(), meta.ino()) == self.identity {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "the lock of {} does not cover {}",
            self.root.display(),
            root.display()
        )))
    }
}

pub(super) fn lock(path: &Path, how: LockWait) -> io::Result<ScratchLock> {
    ScratchLock::take(lock_file(path)?, how)
}

pub(super) enum LockWait {
    Block,
    Try,
}

#[derive(Debug)]
pub(super) struct ScratchLock(File);

impl ScratchLock {
    pub(super) fn take(file: File, how: LockWait) -> io::Result<Self> {
        match how {
            LockWait::Block => file.lock()?,
            LockWait::Try => file.try_lock().map_err(|error| match error {
                std::fs::TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
                std::fs::TryLockError::Error(error) => error,
            })?,
        }
        Ok(Self(file))
    }
}

impl Drop for ScratchLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(super) fn lock_file(path: &Path) -> io::Result<File> {
    outside_account(path)?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(test)]
mod tests;
