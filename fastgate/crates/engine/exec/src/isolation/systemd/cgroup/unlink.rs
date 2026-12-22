//! Prove collection of an open cgroup directory.

use fastgate_base::bounded_io;
use fastgate_base::deadline::MonotonicDeadline;
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, fstatfs, openat, statat};
use rustix::io::Errno;
use std::io;
use std::time::{Duration, Instant};

mod watch;
pub use watch::Removal;

const UNLINK_GRACE: Duration = Duration::from_millis(200);
const COLLECTION_POLL: Duration = Duration::from_millis(1);
pub const MIN_PROBE_WINDOW: Duration = Duration::from_millis(1);

/// Until when a Stop may wait for its answer, so that its caller can still look at the pin before
/// `deadline`. A quarter of the time left is kept for that, and never more than one bounded read
/// takes.
pub fn answer_by(deadline: Instant) -> Instant {
    let left = deadline.saturating_duration_since(Instant::now());
    deadline - (left / 4).min(bounded_io::READ_TIMEOUT)
}

/// Whether the pinned cgroup directory is gone. A zero link count proves it. Kernels whose kernfs
/// can report a removed directory with a nonzero link count (fixed upstream by 507d8ce13f5b) get
/// a second proof, which reads the parent through the pin's own `..`: a removed directory keeps
/// its original parent there, so no pathname is resolved and no other directory can stand in.
pub fn proved_unlinked(group: &OwnedFd) -> io::Result<bool> {
    observe(group, Facts::UntilDecided).map(proves_unlinked)
}

/// Every fact, with the zero-link shortcut skipped, so a test on a fixed kernel can drive the
/// second proof against a real cgroup.
#[cfg(test)]
pub(crate) fn observe_past_links(group: &OwnedFd) -> io::Result<Observed> {
    observe(group, Facts::All)
}

/// What a probe saw of a pinned cgroup directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observed {
    /// `st_nlink` read zero.
    pub zero_links: bool,
    pub cgroup2: bool,
    /// The pin's `..` is another directory on the same cgroup v2 filesystem. The root, and the
    /// root of any mount of the hierarchy, has no `cgroup.events`, so it must never reach the
    /// second proof.
    pub below_root: bool,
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

/// Whether the pin's parent lists an entry with the pin's device and inode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InParent {
    Present,
    Absent,
    /// Not read.
    Unknown,
}

/// The decision, over facts only. A zero link count proves removal. Otherwise all four cgroup v2
/// facts must agree; anything less leaves the cgroup unproved.
pub fn proves_unlinked(seen: Observed) -> bool {
    seen.zero_links
        || (seen.cgroup2
            && seen.below_root
            && seen.events == Events::Gone
            && seen.in_parent == InParent::Absent)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Facts {
    UntilDecided,
    All,
}

const CGROUP2_SUPER_MAGIC: i128 = 0x6367_7270;
const PARENT: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
pub(super) const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn observe(group: &OwnedFd, facts: Facts) -> io::Result<Observed> {
    let all = facts == Facts::All;
    let stat = fstat(group)?;
    let mut seen = Observed {
        zero_links: !all && stat.st_nlink == 0,
        cgroup2: false,
        below_root: false,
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
    // A live cgroup stops here, so its probe needs no permission above it.
    if seen.events != Events::Gone && !all {
        return Ok(seen);
    }
    // `..` of a directory is its kernel parent, also after removal; it is never a path lookup.
    // `O_PATH` needs only search permission, which the root check is enough for.
    let up = openat(group, "..", PARENT, Mode::empty())?;
    let up_stat = fstat(&up)?;
    seen.below_root = up_stat.st_dev == stat.st_dev && up_stat.st_ino != stat.st_ino;
    if seen.below_root || all {
        let parent = openat(&up, ".", DIRECTORY, Mode::empty())?;
        seen.in_parent = listed(&parent, &stat)?;
    }
    Ok(seen)
}

/// Scan the pinned parent for a directory entry with the pin's identity.
fn listed(parent: &OwnedFd, pin: &Stat) -> io::Result<InParent> {
    for entry in Dir::read_from(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        let skip = name == c"."
            || name == c".."
            || !matches!(entry.file_type(), FileType::Directory | FileType::Unknown);
        if skip {
            continue;
        }
        match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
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

fn retry_before(remaining: impl Fn() -> Duration, poll: Duration) -> bool {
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

    fn seen(links: u64, below_root: bool, events: Events, in_parent: InParent) -> Observed {
        Observed {
            zero_links: links == 0,
            cgroup2: true,
            below_root,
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
    fn present_or_unread_events_leave_a_stale_link_count_unproved() {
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
    fn the_root_is_never_proved_by_the_fallback() {
        assert!(!proves_unlinked(seen(
            2,
            false,
            Events::Gone,
            InParent::Absent
        )));
    }

    #[test]
    fn another_filesystem_is_never_proved_by_the_fallback() {
        let mut other = seen(2, true, Events::Gone, InParent::Absent);
        other.cgroup2 = false;
        assert!(!proves_unlinked(other));
    }

    #[test]
    fn a_reused_name_does_not_hide_or_fake_the_original_inode() {
        let root = tempfile::tempdir().expect("parent");
        let path = root.path().join("owned");
        fs::create_dir(&path).expect("original");
        let parent: OwnedFd = File::open(root.path()).expect("parent").into();
        // Keep the original open, so the filesystem cannot hand its inode to the new directory.
        let pin = File::open(&path).expect("pin");
        let first = fstat(&pin).expect("stat");
        assert_eq!(listed(&parent, &first).expect("scan"), InParent::Present);
        fs::remove_dir(&path).expect("remove the original");
        fs::create_dir(&path).expect("a new directory takes the name");
        let reused = fstat(File::open(&path).expect("pin")).expect("stat");
        assert_ne!(
            reused.st_ino, first.st_ino,
            "the new directory is a different inode"
        );
        assert_eq!(listed(&parent, &first).expect("scan"), InParent::Absent);
        assert_eq!(listed(&parent, &reused).expect("scan"), InParent::Present);
    }

    #[test]
    fn a_linked_directory_off_cgroup2_is_not_proved_until_its_links_drop() {
        let root = tempfile::tempdir().expect("parent");
        let path = root.path().join("owned");
        fs::create_dir(&path).expect("original");
        let group: OwnedFd = File::open(&path).expect("pin").into();
        assert!(!proved_unlinked(&group).expect("probe"));
        let all = observe_past_links(&group).expect("facts");
        assert!(!all.cgroup2 && !proves_unlinked(all));
        fs::remove_dir(&path).expect("remove");
        assert!(proved_unlinked(&group).expect("probe"));
    }
}
