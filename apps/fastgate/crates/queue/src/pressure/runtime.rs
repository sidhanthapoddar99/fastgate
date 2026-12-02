//! A boot-local recorder lives on the account's private runtime tmpfs.

use rustix::fs::{self, Mode, OFlags};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

const TMPFS: i64 = 0x0102_1994;

pub(super) fn directory(create: bool) -> io::Result<Option<PathBuf>> {
    let base = crate::scope::runtime_dir();
    if !verified(&base)? {
        return Ok(None);
    }
    let dir = base.join("fastgate-pressure-v2");
    if create {
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(verified(&dir)?.then_some(dir))
}

fn verified(path: &Path) -> io::Result<bool> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = match fs::open(path, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let stat = fs::fstat(&fd)?;
    Ok(stat.st_uid == rustix::process::geteuid().as_raw()
        && stat.st_mode & 0o077 == 0
        && fs::fstatfs(&fd)?.f_type == TMPFS)
}
