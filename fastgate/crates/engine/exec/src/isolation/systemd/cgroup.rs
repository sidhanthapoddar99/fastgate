//! cgroup and systemd unit control: the user manager and how to reach it, what a failed start of a
//! transient unit proves, and retirement evidence from a cgroup whose ownership the caller has already checked.

use fastgate_base::deadline::MonotonicDeadline;
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, fstat, openat};
use rustix::io::Errno;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub mod manager;
pub(crate) mod transient;
pub mod unlink;
pub mod usage;

/// The root of the cgroup v2 tree.
pub const ROOT: &str = "/sys/fs/cgroup";

/// The folder of a cgroup path such as `/user.slice/x.scope`.
pub fn dir(rel: &str) -> PathBuf {
    Path::new(ROOT).join(rel.trim_start_matches('/'))
}

/// The cgroup folder this process runs in.
pub fn own() -> Result<PathBuf, String> {
    of_file(Path::new("/proc/self/cgroup"))
}

/// The cgroup folder process `pid` runs in.
pub fn of_process(pid: u32) -> Result<PathBuf, String> {
    of_file(&PathBuf::from(format!("/proc/{pid}/cgroup")))
}

/// The cgroup v2 folder a `/proc/<pid>/cgroup` file names, or why it could not be read.
fn of_file(file: &Path) -> Result<PathBuf, String> {
    let unreadable =
        |why: &dyn std::fmt::Display| format!("{} could not be read: {why}", file.display());
    let text = fastgate_base::bounded_io::text(file).map_err(|e| unreadable(&e))?;
    let rel = fastgate_base::kernel_files::cgroup_path(&text)
        .ok_or_else(|| unreadable(&"no cgroup v2 line"))?;
    Ok(dir(rel))
}

static IO: fastgate_base::io_pool::IoPool = fastgate_base::io_pool::IoPool::new("fastgate-cgroup");

pub(crate) fn within<T: Send + 'static>(
    deadline: Instant,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    IO.run(deadline, work)
}

/// Asks the kernel to end every process of the scope at `dir` when it kills one of them for
/// memory, and reads the bit back. Scopes start with `OOMPolicy=continue`, so systemd neither sets
/// this bit nor marks the unit failed with `oom-kill`, which a desktop reports as an application it
/// stopped for low memory. systemd also writes 0 back whenever it applies the unit's settings
/// again, which another unit starting nearby can cause at any time, so nothing relies on the bit
/// staying set.
pub(crate) fn kill_as_group(dir: &Path, deadline: Instant) -> Result<(), String> {
    use std::io::Write;
    let file = dir.join("memory.oom.group");
    let target = file.clone();
    let read = within(deadline, move || {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&target)?
            .write_all(b"1")?;
        std::fs::read_to_string(&target)
    })
    .map_err(|e| format!("{} could not be set to 1: {e}", file.display()))?;
    if read.trim() != "1" {
        return Err(format!("{} reads {}, not 1", file.display(), read.trim()));
    }
    Ok(())
}

/// The manager's ID binds an activation to the linked inode, even when its pathname is reused.
pub fn verify_id(group: &OwnedFd, manager_id: Option<&str>) -> Result<rustix::fs::Stat, String> {
    let expected = manager_id
        .and_then(|id| id.parse::<u64>().ok())
        .filter(|id| *id != 0)
        .ok_or("systemd did not supply a cgroup ID")?;
    let stat = fstat(group).map_err(|e| e.to_string())?;
    if stat.st_ino != expected || unlinked(group).map_err(|e| e.to_string())? {
        return Err("systemd's cgroup changed before pinning".into());
    }
    Ok(stat)
}

/// Opens the cgroup folder named `dir` to hold it and read its files, and follows no link there.
/// Call from a bounded filesystem worker.
pub(crate) fn open_dir(dir: &Path) -> rustix::io::Result<OwnedFd> {
    rustix::fs::open(dir, unlink::DIRECTORY, Mode::empty())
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

/// Whether this pinned directory is gone, by the one proof in [`unlink::proved_unlinked`]. Call
/// from a bounded filesystem worker. An error proves nothing either way.
pub fn unlinked(group: &OwnedFd) -> io::Result<bool> {
    unlink::proved_unlinked(group)
}

/// Read a retirement counter from a verified directory. `None` proves that exact cgroup was
/// unlinked. An unreadable counter in a group that still exists cannot prove retirement.
pub fn retirement_file(
    group: &OwnedFd,
    name: &str,
    cutoff: MonotonicDeadline,
) -> io::Result<Option<String>> {
    retirement_read(group, cutoff, || control_file(group, name))
}

/// One read of a pinned cgroup's control file, which does not wait. What an error says of the
/// cgroup is the caller's to prove.
pub(crate) fn control_file(group: &OwnedFd, name: &str) -> io::Result<String> {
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
}

/// Whether a `cgroup.events` text says its cgroup or one below it holds a process. `None` when it
/// does not say, which is never empty.
pub(crate) fn populated(events: &str) -> Option<bool> {
    let mut lines = events.lines().map(str::trim);
    match lines.find_map(|line| line.strip_prefix("populated "))? {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

/// As [`retirement_file`], inside the cutoff of the bounded read the caller already runs in.
pub fn retirement_file_now(group: &OwnedFd, name: &str) -> io::Result<Option<String>> {
    let cutoff = fastgate_base::bounded_io::call_cutoff()
        .ok_or_else(fastgate_base::bounded_io::read_timeout)?;
    retirement_file(group, name, cutoff)
}

pub(crate) fn retirement_read<T>(
    group: &OwnedFd,
    cutoff: MonotonicDeadline,
    read: impl FnOnce() -> io::Result<T>,
) -> io::Result<Option<T>> {
    retirement_read_with(cutoff, read, || unlink::proved_unlinked(group))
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
    fn only_a_plain_zero_reads_as_empty() {
        assert_eq!(populated("populated 0\nfrozen 0\n"), Some(false));
        assert_eq!(populated("frozen 0\npopulated 1\n"), Some(true));
        for unsaid in ["", "frozen 0\n", "populated \n", "populated 2\n"] {
            assert_eq!(populated(unsaid), None, "{unsaid:?}");
        }
    }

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
                    let removed = unlinked(&pin)?;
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
