//! Retirement evidence from a cgroup whose ownership the caller has already checked.

use crate::deadline::MonotonicDeadline;
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, fstat, openat};
use rustix::io::Errno;
use std::io::{self, Read};
use std::path::Path;
use std::time::Instant;

pub mod unlink;

static IO: crate::io_pool::IoPool = crate::io_pool::IoPool::new("fastgate-cgroup");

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

/// The directory a cgroup at `dir` was created in, which backs the second unlink proof. A path
/// with no parent proves nothing, so it is an error.
pub fn parent_of(dir: &Path) -> io::Result<&Path> {
    dir.parent()
        .ok_or_else(|| io::Error::other(format!("{} has no parent cgroup", dir.display())))
}

/// Whether this pinned directory, created in `parent`, is gone. Call from a bounded filesystem
/// worker. An unreadable pin proves nothing.
pub fn unlinked(group: &OwnedFd, parent: &Path) -> bool {
    unlink::read_unlinked_in(group, parent).unwrap_or(false)
}

/// Read a retirement counter from a verified directory. `None` proves that exact cgroup was
/// unlinked. An unreadable counter in a group that still exists cannot prove retirement.
pub fn retirement_file(
    group: &OwnedFd,
    parent: &Path,
    name: &str,
    cutoff: MonotonicDeadline,
) -> io::Result<Option<String>> {
    retirement_read(group, parent, cutoff, || {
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
    parent: &Path,
    cutoff: MonotonicDeadline,
    read: impl FnOnce() -> io::Result<T>,
) -> io::Result<Option<T>> {
    retirement_read_with(cutoff, read, || unlink::read_unlinked_in(group, parent))
}

fn retirement_read_with<T>(
    cutoff: MonotonicDeadline,
    read: impl FnOnce() -> io::Result<T>,
    probe: impl FnMut() -> io::Result<bool>,
) -> io::Result<Option<T>> {
    match read() {
        Ok(value) => Ok(Some(value)),
        Err(e) if unlink::collected(Errno::from_io_error(&e), Some(cutoff), probe, || true) => {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    #[test]
    fn an_expired_or_unrelated_counter_error_cannot_prove_removal() {
        for (budget, errno) in [
            (Duration::ZERO, Errno::NODEV),
            (Duration::from_secs(2), Errno::IO),
        ] {
            let error = retirement_read_with(
                MonotonicDeadline::after(budget).expect("counter cutoff"),
                || Err::<String, _>(errno.into()),
                || panic!("this error cannot authorize an unlink probe"),
            )
            .expect_err("leave the counter error intact");
            assert_eq!(Errno::from_io_error(&error), Some(errno));
        }
    }

    #[test]
    fn a_retirement_counter_can_disappear_before_its_cgroup_unlinks() {
        for errno in [Errno::NODEV, Errno::NOENT] {
            let parent = tempfile::tempdir().expect("fixture");
            let group = parent.path().join("target.slice");
            fs::create_dir(&group).expect("linked cgroup");
            let counter = group.join("pids.current");
            fs::write(&counter, "0\n").expect("counter");
            let pin = fs::File::open(&group)
                .expect("pin the original group")
                .into();
            let mut first = true;
            let result = retirement_read_with(
                MonotonicDeadline::after(Duration::from_secs(2)).expect("counter cutoff"),
                || {
                    fs::remove_file(&counter).expect("the kernel clears the counter first");
                    Err::<String, _>(errno.into())
                },
                || {
                    let removed = unlinked(&pin, parent.path());
                    if std::mem::take(&mut first) {
                        assert!(group.is_dir() && !counter.exists() && !removed);
                        fs::remove_dir(&group).expect("finish unlink after the linked observation");
                    }
                    Ok(removed)
                },
            );
            assert_eq!(result.expect("the original group retired"), None, "{errno}");
        }
    }
}
