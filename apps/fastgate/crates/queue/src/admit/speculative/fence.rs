//! A foreground coordinator can reserve the machine before it reaches ticket publication.

use crate::store::{Store, io};
use fastgate_diag::Result;
use fastgate_home::flock::FileLock;
use rustix::fs::{self, Mode, OFlags};
use rustix::io::Errno;
use std::fs::File;
use std::fs::TryLockError;
use std::time::{Duration, Instant};

pub(super) const NAME: &str = "speculative.lock";

const FLAGS: OFlags = OFlags::RDWR
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

pub(super) fn open(store: &Store, prepare: bool) -> Result<Option<File>> {
    let path = store.shared_root().join(NAME);
    let flags = if prepare {
        FLAGS | OFlags::CREATE
    } else {
        FLAGS
    };
    let file = match fs::open(&path, flags, Mode::RUSR | Mode::WUSR) {
        Ok(file) => file,
        Err(Errno::NOENT) if !prepare => return Ok(None),
        Err(why) => return Err(io(&path, "opened", &why.into())),
    };
    let stat = fs::fstat(&file).map_err(|why| io(&path, "inspected", &why.into()))?;
    if fs::FileType::from_raw_mode(stat.st_mode) != fs::FileType::RegularFile
        || stat.st_nlink != 1
        || stat.st_uid != rustix::process::geteuid().as_raw()
    {
        return Err(io(
            &path,
            "inspected",
            &std::io::Error::other("unexpected speculative interlock owner or kind"),
        ));
    }
    Ok(Some(File::from(file)))
}

pub(super) fn shared(store: &Store, deadline: Instant) -> Result<Option<FileLock>> {
    let Some(file) = open(store, false)? else {
        return Ok(None);
    };
    loop {
        match file.try_lock_shared() {
            Ok(()) => return Ok(Some(FileLock::from_locked(file))),
            Err(TryLockError::Error(why)) => {
                return Err(io(store.root(), "entered foreground", &why));
            }
            Err(TryLockError::WouldBlock) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io(
                        store.root(),
                        "entered foreground",
                        &std::io::Error::from(std::io::ErrorKind::TimedOut),
                    ));
                }
                std::thread::sleep(remaining.min(Duration::from_millis(2)));
            }
        }
    }
}

pub(super) fn idle(store: &Store) -> Result<Option<FileLock>> {
    let Some(file) = open(store, false)? else {
        return Ok(None);
    };
    match FileLock::try_exclusive(file) {
        Ok(lock) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(why)) => Err(io(store.root(), "verified foreground idle", &why)),
    }
}
