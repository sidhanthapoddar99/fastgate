//! Advisory file locks, through std's `File::lock`, which is `flock` on Linux. The kernel frees a
//! lock when its holder dies, so a killed run never leaves a server locked.
//!
//! A run holds a server's lock shared while it uses the server; start, stop and garbage collection
//! take it exclusively, so a server is never stopped under a run.

use fastgate_base::fs::flock::FileLock;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Shared,
    Exclusive,
}

/// A held lock. Dropping it releases the lock.
pub(crate) type Held = FileLock;

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

/// How many processes or threads wait now for the lock on `path`, as the kernel's lock table lists
/// its blocked waiters. Tests wait for this state instead of for a time.
#[cfg(any(test, feature = "test-fixtures"))]
pub(crate) fn blocked_waiters(path: &Path) -> io::Result<usize> {
    let meta = std::fs::metadata(path)?;
    let dev = rustix::fs::Dev::from(meta.dev());
    let file = format!(
        "{:02x}:{:02x}:{}",
        rustix::fs::major(dev),
        rustix::fs::minor(dev),
        meta.ino()
    );
    let table = std::fs::read_to_string("/proc/locks")?;
    Ok(table
        .lines()
        .filter(|line| line.contains("->") && line.split_whitespace().any(|w| w == file))
        .count())
}

/// Per-user admission shared by every fastgate home, checkout and process on this machine.
pub(crate) fn admission_dir() -> io::Result<PathBuf> {
    let uid = rustix::process::geteuid().as_raw();
    let path = PathBuf::from(format!("/tmp/fast-gate-db-admission-{uid}"));
    match std::fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let stat = std::fs::symlink_metadata(&path)?;
    if !stat.is_dir() || stat.uid() != uid || stat.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "the database admission directory is not private",
        ));
    }
    Ok(path)
}

/// Wait for the lock at `path`, creating the file when absent.
pub(crate) fn acquire(path: &Path, mode: Mode) -> io::Result<Held> {
    let file = open(path)?;
    match mode {
        Mode::Shared => file.lock_shared()?,
        Mode::Exclusive => file.lock()?,
    }
    Ok(Held::from_locked(file))
}

/// Take the lock at `path` only if no one holds it in a conflicting mode.
pub(crate) fn try_acquire(path: &Path, mode: Mode) -> io::Result<Option<Held>> {
    let file = open(path)?;
    let got = match mode {
        Mode::Shared => file.try_lock_shared(),
        Mode::Exclusive => file.try_lock(),
    };
    match got {
        Ok(()) => Ok(Some(Held::from_locked(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// As [`acquire`], for a file that whoever holds its lock may remove. A lock on a removed file keeps
/// nobody out, so it is let go and the file that is at `path` now is locked instead.
pub(crate) fn acquire_removable(path: &Path, mode: Mode) -> io::Result<Held> {
    loop {
        let held = acquire(path, mode)?;
        if is_at(&held, path)? {
            return Ok(held);
        }
    }
}

/// As [`try_acquire`], for a file as [`acquire_removable`] locks it.
pub(crate) fn try_acquire_removable(path: &Path, mode: Mode) -> io::Result<Option<Held>> {
    loop {
        match try_acquire(path, mode)? {
            Some(held) if !is_at(&held, path)? => {}
            taken => return Ok(taken),
        }
    }
}

/// Whether the locked file is the one at `path`.
fn is_at(held: &Held, path: &Path) -> io::Result<bool> {
    let own = held.file().metadata()?;
    match std::fs::symlink_metadata(path) {
        Ok(there) => Ok((there.dev(), there.ino()) == (own.dev(), own.ino())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_holders_share_and_exclude_an_exclusive_one() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("lock");
        let a = acquire(&path, Mode::Shared).expect("shared");
        let b = try_acquire(&path, Mode::Shared).expect("try");
        assert!(b.is_some(), "two shared holders");
        assert!(try_acquire(&path, Mode::Exclusive).expect("try").is_none());
        // A fork can briefly retain the open file description after the hold ends.
        let _inherited = a.file().try_clone().expect("shared file description");
        drop((a, b));
        let x = try_acquire(&path, Mode::Exclusive).expect("try");
        assert!(x.is_some(), "free once both left");
        assert!(try_acquire(&path, Mode::Shared).expect("try").is_none());
    }
}
