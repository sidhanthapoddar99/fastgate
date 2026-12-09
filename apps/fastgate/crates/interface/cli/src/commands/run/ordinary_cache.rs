//! A checkout lock coordinating fresh runs with a gate.

#[cfg(target_os = "linux")]
mod enclosing;
mod hold;

use fastgate_base::fs::flock::FileLock;
use hold::Hold;

pub(super) fn hold(root: &Path) -> Result<Hold, crate::frame::spec::Failure> {
    hold::take(root)
}
#[cfg(unix)]
use rustix::fs::{self, CWD, Mode, OFlags};
#[cfg(unix)]
use std::fs::File;
use std::{io, path::Path};

/// The checkout lock's name in its Git folder.
const LOCK: &str = "fastgate-checkout.lock";

pub(crate) fn checkout_lock(git_dir: &Path, exclusive: bool) -> io::Result<FileLock> {
    open_lock(&git_dir.join(LOCK), exclusive, false)
}

/// Without `wait`, return `WouldBlock` when another process holds this lock.
fn open_lock(path: &Path, exclusive: bool, wait: bool) -> io::Result<FileLock> {
    #[cfg(unix)]
    let file = fs::openat(
        CWD,
        path,
        OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::RUSR | Mode::WUSR,
    )
    .map(File::from)?;
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
            .open(path)?
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || fastgate_base::fs::file::is_link(&metadata) {
        return Err(io::Error::other("the checkout lock is not a regular file"));
    }
    match (exclusive, wait) {
        (true, false) => FileLock::try_exclusive(file).map_err(io::Error::from),
        (true, true) => FileLock::exclusive(file),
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
