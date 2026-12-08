//! Prove collection of an open cgroup directory.

use crate::deadline::MonotonicDeadline;
use rustix::fd::OwnedFd;
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, fstatfs, open, openat, statat,
};
use rustix::io::Errno;
use std::io;
use std::path::Path;
use std::time::Duration;

const UNLINK_GRACE: Duration = Duration::from_millis(200);
const COLLECTION_POLL: Duration = Duration::from_millis(1);
const MIN_PROBE_WINDOW: Duration = Duration::from_millis(1);

/// Whether the pinned cgroup directory is gone. A zero link count proves it. Kernels whose kernfs
/// can report a removed directory with a nonzero link count (fixed upstream by 507d8ce13f5b) get
/// a second proof. `parent` is the directory the cgroup was created in. Cgroup v2 cannot rename
/// a directory, so a cgroup that is still linked is listed in that parent.
pub fn read_unlinked_in(group: &OwnedFd, parent: &Path) -> io::Result<bool> {
    observe(group, parent).map(proves_unlinked)
}

/// What a probe saw of a pinned cgroup directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observed {
    /// `st_nlink` read zero.
    pub zero_links: bool,
    pub cgroup2: bool,
    pub events: Events,
    pub in_parent: InParent,
}

/// Whether the pinned directory still has its core `cgroup.events` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Events {
    Present,
    /// The lookup failed with `ENOENT` or `ENODEV`, as it does in a removed kernfs directory.
    Gone,
    /// Not read, or failed another way.
    Unknown,
}

/// Whether the parent lists an entry with the pin's device and inode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InParent {
    Present,
    Absent,
    /// Not read, or the parent is on another device.
    Unknown,
}

/// The decision, over facts only. A zero link count proves removal. Otherwise all three
/// cgroup v2 facts must agree; anything less leaves the cgroup unproved.
pub fn proves_unlinked(seen: Observed) -> bool {
    seen.zero_links
        || (seen.cgroup2 && seen.events == Events::Gone && seen.in_parent == InParent::Absent)
}

const CGROUP2_SUPER_MAGIC: i128 = 0x6367_7270;

fn observe(group: &OwnedFd, parent: &Path) -> io::Result<Observed> {
    let stat = fstat(group)?;
    let mut seen = Observed {
        zero_links: stat.st_nlink == 0,
        cgroup2: false,
        events: Events::Unknown,
        in_parent: InParent::Unknown,
    };
    if seen.zero_links {
        return Ok(seen);
    }
    seen.cgroup2 = i128::from(fstatfs(group)?.f_type) == CGROUP2_SUPER_MAGIC;
    if !seen.cgroup2 {
        return Ok(seen);
    }
    seen.events = match openat(
        group,
        "cgroup.events",
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(_) => Events::Present,
        Err(Errno::NOENT | Errno::NODEV) => Events::Gone,
        Err(_) => Events::Unknown,
    };
    if seen.events == Events::Gone {
        seen.in_parent = listed(parent, &stat)?;
    }
    Ok(seen)
}

/// Scan `parent` for a directory entry with the pin's identity. A missing parent lists
/// nothing: cgroup v2 removes only empty directories, so its children went first.
fn listed(parent: &Path, pin: &Stat) -> io::Result<InParent> {
    let dir = match open(
        parent,
        OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(InParent::Absent),
        Err(error) => return Err(error.into()),
    };
    if fstat(&dir)?.st_dev != pin.st_dev {
        return Ok(InParent::Unknown);
    }
    for entry in Dir::read_from(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let skip = name == c"."
            || name == c".."
            || !matches!(entry.file_type(), FileType::Directory | FileType::Unknown);
        if skip {
            continue;
        }
        match statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) if (st.st_dev, st.st_ino) == (pin.st_dev, pin.st_ino) => {
                return Ok(InParent::Present);
            }
            Ok(_) | Err(Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(InParent::Absent)
}

/// Repeat the caller's bounded probe until it proves unlink or the caller ends the wait.
pub fn await_unlinked<E>(
    mut probe: impl FnMut() -> Result<bool, E>,
    mut retry: impl FnMut() -> bool,
) -> Result<bool, E> {
    let mut read_error = None;
    loop {
        match probe() {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error) => read_error = Some(error),
        }
        if !retry() {
            return read_error.map_or(Ok(false), Err);
        }
    }
}

pub fn retry_before(remaining: impl Fn() -> Duration, poll: Duration) -> bool {
    let Some(delay) = retry_delay(remaining(), poll) else {
        return false;
    };
    std::thread::sleep(delay);
    !remaining().is_zero()
}

pub fn retry_delay(remaining: Duration, poll: Duration) -> Option<Duration> {
    // In the last partial interval leave time on both sides of the next probe.
    (remaining > MIN_PROBE_WINDOW).then(|| poll.min(remaining / 2))
}

/// A counter can lose its file before the kernel unlinks its directory. Wait briefly for the
/// pinned directory to unlink, then check any name evidence the caller also needs.
pub fn collected(
    error: Option<Errno>,
    cutoff: Option<MonotonicDeadline>,
    probe: impl FnMut() -> io::Result<bool>,
    confirm: impl FnOnce() -> bool,
) -> bool {
    if !matches!(error, Some(Errno::NODEV | Errno::NOENT)) {
        return false;
    }
    let grace = MonotonicDeadline::after(UNLINK_GRACE).expect("cgroup unlink grace");
    let end = cutoff.map_or(grace, |cutoff| cutoff.min(grace));
    !end.expired()
        && await_unlinked(probe, || retry_before(|| end.remaining(), COLLECTION_POLL))
            .unwrap_or(false)
        && !end.expired()
        && confirm()
        && !end.expired()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};

    fn seen(links: u64, cgroup2: bool, events: Events, in_parent: InParent) -> Observed {
        Observed {
            zero_links: links == 0,
            cgroup2,
            events,
            in_parent,
        }
    }

    #[test]
    fn a_linked_live_cgroup_is_not_proved() {
        assert!(!proves_unlinked(seen(
            2,
            true,
            Events::Present,
            InParent::Present
        )));
    }

    #[test]
    fn a_zero_link_count_proves_removal() {
        assert!(proves_unlinked(seen(
            0,
            false,
            Events::Unknown,
            InParent::Unknown
        )));
    }

    #[test]
    fn a_stale_link_count_is_proved_by_lost_events_and_an_absent_inode() {
        assert!(proves_unlinked(seen(
            2,
            true,
            Events::Gone,
            InParent::Absent
        )));
    }

    #[test]
    fn present_events_leave_a_stale_link_count_unproved() {
        assert!(!proves_unlinked(seen(
            2,
            true,
            Events::Present,
            InParent::Absent
        )));
        assert!(!proves_unlinked(seen(
            2,
            true,
            Events::Unknown,
            InParent::Absent
        )));
    }

    #[test]
    fn a_listed_or_unread_inode_leaves_a_stale_link_count_unproved() {
        assert!(!proves_unlinked(seen(
            2,
            true,
            Events::Gone,
            InParent::Present
        )));
        assert!(!proves_unlinked(seen(
            2,
            true,
            Events::Gone,
            InParent::Unknown
        )));
    }

    #[test]
    fn another_filesystem_is_never_proved_by_the_fallback() {
        assert!(!proves_unlinked(seen(
            2,
            false,
            Events::Gone,
            InParent::Absent
        )));
    }

    fn pin(path: &Path) -> OwnedFd {
        File::open(path).expect("pin the original directory").into()
    }

    #[test]
    fn a_reused_name_does_not_hide_or_fake_the_original_inode() {
        let root = tempfile::tempdir().expect("parent");
        let path = root.path().join("owned");
        fs::create_dir(&path).expect("original");
        let original = pin(&path);
        let first = fstat(&original).expect("stat");
        assert_eq!(
            listed(root.path(), &first).expect("scan"),
            InParent::Present
        );
        fs::remove_dir(&path).expect("remove the original");
        fs::create_dir(&path).expect("a new directory takes the name");
        let reused = fstat(pin(&path)).expect("stat");
        assert_ne!(
            reused.st_ino, first.st_ino,
            "the new directory is a different inode"
        );
        assert_eq!(listed(root.path(), &first).expect("scan"), InParent::Absent);
        assert_eq!(
            listed(root.path(), &reused).expect("scan"),
            InParent::Present
        );
    }

    #[test]
    fn a_missing_parent_lists_nothing() {
        let root = tempfile::tempdir().expect("root");
        let gone = root.path().join("gone");
        let any = fstat(pin(root.path())).expect("stat");
        assert_eq!(listed(&gone, &any).expect("scan"), InParent::Absent);
    }

    #[test]
    fn a_linked_directory_off_cgroup2_is_not_proved() {
        let root = tempfile::tempdir().expect("parent");
        let path = root.path().join("owned");
        fs::create_dir(&path).expect("original");
        let group = pin(&path);
        assert!(!read_unlinked_in(&group, root.path()).expect("probe"));
        fs::remove_dir(&path).expect("remove");
        assert!(read_unlinked_in(&group, root.path()).expect("probe"));
    }
}
