//! Retirement evidence from a cgroup whose ownership the caller has already checked.

use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, fstat, openat};
use rustix::io::Errno;
use std::io::{self, Read};

/// Open a direct cgroup child without resolving a replacement parent or following a link.
pub(crate) fn child(parent: &OwnedFd, name: &str) -> rustix::io::Result<OwnedFd> {
    openat(
        parent,
        name,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

pub(crate) fn unlinked(group: &OwnedFd) -> bool {
    fstat(group).is_ok_and(|stat| stat.st_nlink == 0)
}

/// Read a retirement counter from a verified directory. `None` proves that exact cgroup was
/// unlinked. An unreadable counter in a group that still exists cannot prove retirement.
pub fn retirement_file(group: &OwnedFd, name: &str) -> io::Result<Option<String>> {
    retirement_read(group, || {
        let fd = openat(
            group,
            name,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut text = String::new();
        std::fs::File::from(fd)
            .take(4096)
            .read_to_string(&mut text)?;
        Ok(text)
    })
}

pub(crate) fn retirement_read<T>(
    group: &OwnedFd,
    read: impl FnOnce() -> io::Result<T>,
) -> io::Result<Option<T>> {
    match read() {
        Ok(value) => Ok(Some(value)),
        Err(e) if removal_error(&e) && unlinked(group) => Ok(None),
        Err(e) => Err(e),
    }
}

fn removal_error(error: &io::Error) -> bool {
    let code = error.raw_os_error();
    code == Some(Errno::NODEV.raw_os_error()) || code == Some(Errno::NOENT.raw_os_error())
}
