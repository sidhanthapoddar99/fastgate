//! Retirement evidence from a cgroup whose ownership the caller has already checked.

use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, fstat, openat};
use rustix::io::Errno;
use std::io::{self, Read, Write};
use std::time::Instant;

static IO: crate::io_pool::IoPool = crate::io_pool::IoPool::new("fast-gate-cgroup");

pub(crate) fn within<T: Send + 'static>(
    deadline: Instant,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    IO.run(deadline, work)
}

/// The manager's ID binds an activation to the linked inode, even when its pathname is reused.
pub fn verify_id(group: &OwnedFd, manager_id: Option<&str>) -> Result<rustix::fs::Stat, String> {
    let expected = manager_id
        .and_then(|id| id.parse::<u64>().ok())
        .filter(|id| *id != 0)
        .ok_or("systemd did not supply a cgroup ID")?;
    let stat = fstat(group).map_err(|e| e.to_string())?;
    if stat.st_ino != expected || stat.st_nlink == 0 {
        return Err("systemd's cgroup changed before pinning".into());
    }
    Ok(stat)
}

/// Open a direct cgroup child without resolving a replacement parent or following a link.
pub(crate) fn child(parent: &OwnedFd, name: &str) -> rustix::io::Result<OwnedFd> {
    openat(
        parent,
        name,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

/// Whether this pinned directory is gone. Call from a bounded filesystem worker.
pub fn unlinked(group: &OwnedFd) -> bool {
    fstat(group).is_ok_and(|stat| stat.st_nlink == 0)
}

/// Kill the tree of this pinned inode. The caller waits for this operation on a bounded worker.
pub fn kill_pinned(group: &OwnedFd, deadline: Instant) -> io::Result<()> {
    kill_checked(group, deadline, || Ok(()))
}

/// Fallback for a manager without the invocation-scoped kill method. The fd's invocation
/// attribute must still agree immediately before writing the already-open kill file.
pub(super) fn kill_pinned_invocation(
    group: &OwnedFd,
    invocation: &str,
    deadline: Instant,
) -> io::Result<()> {
    kill_checked(group, deadline, || {
        let mut value = [0_u8; 32];
        let len = rustix::fs::fgetxattr(group, "user.invocation_id", &mut value[..])?;
        if len != value.len() || !value.eq_ignore_ascii_case(invocation.as_bytes()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the pinned cgroup belongs to another invocation",
            ));
        }
        Ok(())
    })
}

fn kill_checked(
    group: &OwnedFd,
    deadline: Instant,
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    crate::io_pool::check_time(deadline)?;
    let file = openat(
        group,
        "cgroup.kill",
        OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    verify()?;
    crate::io_pool::check_time(deadline)?;
    std::fs::File::from(file).write_all(b"1")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fallback_write_requires_the_pinned_invocation_xattr() {
        let dir = tempfile::tempdir().expect("fixture");
        let kill = dir.path().join("cgroup.kill");
        std::fs::write(&kill, "0").expect("fixture kill file");
        let group: OwnedFd = std::fs::File::open(dir.path())
            .expect("pinned group")
            .into();
        let expected = "0123456789abcdef0123456789abcdef";
        let next = "1123456789abcdef0123456789abcdef";
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        assert!(kill_pinned_invocation(&group, expected, deadline).is_err());
        assert_eq!(std::fs::read_to_string(&kill).unwrap(), "0");
        rustix::fs::fsetxattr(
            &group,
            "user.invocation_id",
            next.as_bytes(),
            rustix::fs::XattrFlags::empty(),
        )
        .expect("store the changed invocation on the same inode");
        assert!(kill_pinned_invocation(&group, expected, deadline).is_err());
        assert_eq!(std::fs::read_to_string(&kill).unwrap(), "0");
        kill_pinned_invocation(&group, next, deadline).expect("matching invocation");
        assert_eq!(std::fs::read_to_string(&kill).unwrap(), "1");
    }
}
