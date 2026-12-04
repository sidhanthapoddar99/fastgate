//! Pin home directories so enumeration and deletion never traverse a link or a mount.

use fastgate_store::flock::FileLock;
use rustix::fd::{AsFd, AsRawFd};
use rustix::fs::{self, AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Stat};
use rustix::io::Errno;
use std::ffi::{CStr, CString};
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const INSIDE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

#[derive(Debug)]
pub(super) struct Folder(File);

#[derive(Clone, Copy)]
pub(crate) enum LockMode {
    Shared,
    Exclusive,
    TryShared,
    TryExclusive,
}

pub(super) struct FolderLock<'a>(&'a File);

impl Drop for FolderLock<'_> {
    fn drop(&mut self) {
        // A child can inherit the open file description before close-on-exec takes effect.
        let _ = self.0.unlock();
    }
}

impl AsFd for Folder {
    fn as_fd(&self) -> rustix::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Folder {
    pub(super) fn open(path: &Path) -> io::Result<Option<Self>> {
        match fs::openat2(
            CWD,
            path,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        ) {
            Ok(fd) => Ok(Some(Self(File::from(fd)))),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn child(&self, name: impl rustix::path::Arg) -> io::Result<Option<Self>> {
        match fs::openat2(self, name, DIRECTORY, Mode::empty(), INSIDE) {
            Ok(fd) => Ok(Some(Self(File::from(fd)))),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn control_file(&self, name: &str) -> io::Result<File> {
        let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = fs::openat2(self, name, flags, Mode::RUSR | Mode::WUSR, INSIDE)?;
        let file = File::from(fd);
        if file.metadata()?.is_file() {
            Ok(file)
        } else {
            Err(io::Error::other(
                "the maintenance stamp is not a regular file",
            ))
        }
    }

    pub(super) fn lock(&self, mode: LockMode) -> io::Result<bool> {
        let result = match mode {
            LockMode::Shared => self.0.lock_shared().map_err(TryLockError::Error),
            LockMode::Exclusive => self.0.lock().map_err(TryLockError::Error),
            LockMode::TryShared => self.0.try_lock_shared(),
            LockMode::TryExclusive => self.0.try_lock(),
        };
        match result {
            Ok(()) => Ok(true),
            Err(TryLockError::WouldBlock) => Ok(false),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    pub(super) fn exclusive(&self) -> io::Result<FolderLock<'_>> {
        self.lock_guard(LockMode::Exclusive)?
            .ok_or_else(|| io::ErrorKind::WouldBlock.into())
    }

    pub(super) fn lock_guard(&self, mode: LockMode) -> io::Result<Option<FolderLock<'_>>> {
        if self.lock(mode)? {
            Ok(Some(FolderLock(&self.0)))
        } else {
            Ok(None)
        }
    }

    pub(super) fn locked(self) -> FileLock {
        FileLock::from_locked(self.0)
    }

    pub(super) fn path(&self) -> PathBuf {
        format!("/proc/self/fd/{}", self.0.as_raw_fd()).into()
    }
}

pub(super) fn entries(dir: impl AsFd) -> io::Result<impl Iterator<Item = io::Result<CString>>> {
    Ok(Dir::read_from(dir)?.filter_map(|entry| match entry {
        Ok(entry) if matches!(entry.file_name().to_bytes(), b"." | b"..") => None,
        Ok(entry) => Some(Ok(entry.file_name().to_owned())),
        Err(error) => Some(Err(error.into())),
    }))
}

pub(super) fn stat(dir: impl AsFd, name: impl rustix::path::Arg) -> io::Result<Option<Stat>> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn same(left: &Stat, right: &Stat) -> bool {
    (
        left.st_dev,
        left.st_ino,
        left.st_mode,
        left.st_size,
        modified(left),
    ) == (
        right.st_dev,
        right.st_ino,
        right.st_mode,
        right.st_size,
        modified(right),
    )
}

pub(super) fn modified(stat: &Stat) -> (i64, i64) {
    (stat.st_mtime, stat.st_mtime_nsec as i64)
}

pub(super) fn regular(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode).is_file()
}

pub(super) fn directory(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode).is_dir()
}

pub(super) fn bytes(stat: &Stat) -> u64 {
    u64::try_from(stat.st_size).unwrap_or_default()
}

pub(super) fn unlink(dir: impl AsFd, name: &CStr, flags: AtFlags) -> io::Result<bool> {
    match fs::unlinkat(dir, name, flags) {
        Ok(()) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::io::{FdFlags, fcntl_getfd};

    #[test]
    fn directory_lock_is_released_while_an_inherited_description_is_open() {
        let root = tempfile::tempdir().unwrap();
        let parent = Folder::open(root.path()).unwrap().unwrap();
        fs::mkdirat(&parent, "cache", Mode::RWXU).unwrap();
        let folder = parent.child("cache").unwrap().unwrap();
        let contender = parent.child("cache").unwrap().unwrap();
        for dir in [&parent, &folder] {
            assert!(fcntl_getfd(dir).unwrap().contains(FdFlags::CLOEXEC));
        }

        let guard = folder.exclusive().unwrap();
        let inherited = folder.as_fd().try_clone_to_owned().unwrap();
        let try_lock = || contender.lock_guard(LockMode::TryExclusive).unwrap();
        assert!(try_lock().is_none());
        drop(guard);
        drop(folder);
        assert!(try_lock().is_some());
        drop(inherited);
    }
}
