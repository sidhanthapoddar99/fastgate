//! Read-only process membership of a cgroup tree.

use super::cgroup::unlink::{self, proved_unlinked};
use fastgate_base::bounded_io;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{self, AtFlags, CWD, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// The process IDs in the cgroup at `dir` and every cgroup below it. A cgroup that is gone holds
/// none.
pub fn members(dir: &Path) -> Result<BTreeSet<u32>, String> {
    members_with(dir, Wait::ForUnlink)
}

/// As [`members`], for a caller that looks again soon and must not stall meanwhile: a child cgroup
/// that lost its files but is not yet unlinked is an error at once instead of a short wait.
pub fn members_without_waiting(dir: &Path) -> Result<BTreeSet<u32>, String> {
    members_with(dir, Wait::Never)
}

/// Whether the walk waits for a child cgroup that lost its files to unlink.
#[derive(Clone, Copy)]
enum Wait {
    ForUnlink,
    Never,
}

fn members_with(dir: &Path, wait: Wait) -> Result<BTreeSet<u32>, String> {
    let owned = dir.to_owned();
    bounded_io::with_deadline(move || {
        members_now(
            &owned,
            &|_, group| bounded_io::text_at(group, Path::new("cgroup.procs")),
            &proved_unlinked,
            wait,
        )
        .map_err(io::Error::other)
    })
    .map_err(|e| format!("{} could not be scanned: {e}", dir.display()))
}

fn members_now(
    dir: &Path,
    read: &impl Fn(&Path, &OwnedFd) -> io::Result<String>,
    probe: &impl Fn(&OwnedFd) -> io::Result<bool>,
    wait: Wait,
) -> Result<BTreeSet<u32>, String> {
    let mut out = BTreeSet::new();
    walk(CWD, dir, dir, &mut out, read, probe, wait)?;
    Ok(out)
}

fn walk(
    parent: BorrowedFd<'_>,
    name: &Path,
    dir: &Path,
    out: &mut BTreeSet<u32>,
    read: &impl Fn(&Path, &OwnedFd) -> io::Result<String>,
    probe: &impl Fn(&OwnedFd) -> io::Result<bool>,
    wait: Wait,
) -> Result<(), String> {
    let group = match fs::openat(parent, name, DIRECTORY, Mode::empty()) {
        Ok(group) => group,
        // cgroup v2 refuses rename, so a listed child whose name is gone was removed empty.
        Err(Errno::NOENT) => return Ok(()),
        Err(e) => return Err(format!("{} cannot be opened: {e}", dir.display())),
    };
    let procs = dir.join("cgroup.procs");
    let text = match read(&procs, &group) {
        Ok(text) => text,
        Err(e) if collected(Errno::from_io_error(&e), &group, parent, name, probe, wait) => {
            return Ok(());
        }
        Err(e) => return Err(format!("{} cannot be read: {e}", procs.display())),
    };
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let pid = line
            .parse()
            .map_err(|_| format!("{} holds `{line}`", procs.display()))?;
        out.insert(pid);
    }

    let entries = match Dir::read_from(&group) {
        Ok(entries) => entries,
        Err(e) if collected(Some(e), &group, parent, name, probe, wait) => return Ok(()),
        Err(e) => return Err(format!("{} cannot be listed: {e}", dir.display())),
    };
    walk_children(&group, dir, entries, out, read, probe, wait)
}

/// A read failure can be ignored once the exact pinned cgroup is unlinked and no replacement
/// occupies its name under the pinned parent. A linked or unreadable pin proves nothing.
fn collected(
    error: Option<Errno>,
    group: &OwnedFd,
    parent: BorrowedFd<'_>,
    name: &Path,
    probe: &impl Fn(&OwnedFd) -> io::Result<bool>,
    wait: Wait,
) -> bool {
    let name_gone = || {
        matches!(
            fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW),
            Err(Errno::NOENT)
        )
    };
    match wait {
        Wait::ForUnlink => {
            unlink::collected(error, bounded_io::call_cutoff(), || probe(group), name_gone)
        }
        Wait::Never => {
            matches!(error, Some(Errno::NODEV | Errno::NOENT))
                && probe(group).unwrap_or(false)
                && name_gone()
        }
    }
}

fn walk_children(
    group: &OwnedFd,
    dir: &Path,
    entries: Dir,
    out: &mut BTreeSet<u32>,
    read: &impl Fn(&Path, &OwnedFd) -> io::Result<String>,
    probe: &impl Fn(&OwnedFd) -> io::Result<bool>,
    wait: Wait,
) -> Result<(), String> {
    for entry in entries {
        let entry = entry.map_err(|e| format!("{} cannot be listed: {e}", dir.display()))?;
        let name = entry.file_name().to_bytes();
        if matches!(name, b"." | b"..") {
            continue;
        }
        let name = Path::new(OsStr::from_bytes(name));
        let child = dir.join(name);
        let kind = match entry.file_type() {
            FileType::Unknown => match fs::statat(group, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                Err(Errno::NOENT) => continue,
                Err(e) => return Err(format!("{} cannot be read: {e}", child.display())),
            },
            kind => kind,
        };
        if kind == FileType::Directory {
            walk(group.as_fd(), name, &child, out, read, probe, wait)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::deadline::MonotonicDeadline;
    use std::time::Duration;

    #[test]
    fn a_tree_that_is_gone_holds_nothing_and_one_that_cannot_be_read_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(members(&dir.path().join("gone")), Ok(BTreeSet::new()));
        let fake = dir.path().join("cg");
        std::fs::create_dir_all(fake.join("child")).expect("folders");
        std::fs::write(fake.join("cgroup.procs"), "1\n").expect("write");
        // The intentional missing-file wait belongs to this fixture, so concurrent tests
        // can still use the shared reader pool.
        let missing = members_now(
            &fake,
            &|_, group| bounded_io::text_at(group, Path::new("cgroup.procs")),
            &proved_unlinked,
            Wait::ForUnlink,
        );
        assert!(missing.is_err(), "a linked child with no cgroup.procs");
        std::fs::write(fake.join("child/cgroup.procs"), "2\nx\n").expect("write");
        assert!(members(&fake).is_err(), "a line that is no process ID");
        std::fs::write(fake.join("child/cgroup.procs"), "2\n3\n").expect("write");
        assert_eq!(members(&fake), Ok(BTreeSet::from([1, 2, 3])));
    }

    #[test]
    fn a_child_unlinks_after_its_procs_file_disappears() {
        for error in [Errno::NODEV, Errno::NOENT] {
            collects_after_procs(error);
        }
    }

    fn collects_after_procs(error: Errno) {
        let dir = tempfile::tempdir().expect("temp");
        let child = dir.path().join("gone");
        let child_procs = child.join("cgroup.procs");
        std::fs::create_dir(&child).expect("child cgroup");
        std::fs::write(&child_procs, "").expect("empty child");
        std::fs::write(dir.path().join("cgroup.procs"), "1\n").expect("parent members");
        let sibling = dir.path().join("sibling");
        std::fs::create_dir(&sibling).expect("sibling cgroup");
        std::fs::write(sibling.join("cgroup.procs"), "2\n").expect("sibling members");
        let first = std::cell::Cell::new(true);
        let members = members_now(
            dir.path(),
            &|procs, group| {
                if procs == child_procs {
                    std::fs::remove_file(procs).expect("remove procs before the directory");
                    return Err(error.into());
                }
                bounded_io::text_at(group, Path::new("cgroup.procs"))
            },
            &|group| {
                let gone = proved_unlinked(group)?;
                if first.replace(false) {
                    assert!(child.is_dir() && !child_procs.exists() && !gone);
                    // Finish collection only after the walk sampled the still-linked pin.
                    std::fs::remove_dir(&child).expect("unlink the child after the first probe");
                }
                Ok(gone)
            },
            Wait::ForUnlink,
        );
        assert_eq!(members, Ok(BTreeSet::from([1, 2])), "{error}");
    }

    #[test]
    fn a_child_removal_wait_cannot_outlive_the_walk_cutoff() {
        let dir = tempfile::tempdir().expect("temp");
        let child = dir.path().join("linked");
        std::fs::create_dir(&child).expect("child cgroup");
        let parent = fs::open(dir.path(), DIRECTORY, Mode::empty()).expect("pin the parent");
        let name = Path::new("linked");
        let group = fs::openat(&parent, name, DIRECTORY, Mode::empty()).expect("pin the child");
        let elapsed = MonotonicDeadline::after(Duration::ZERO).expect("elapsed cutoff");
        bounded_io::within_cutoff(Some(elapsed), || {
            assert!(!collected(
                Some(Errno::NODEV),
                &group,
                parent.as_fd(),
                name,
                &|_| panic!("an elapsed walk may not probe the child again"),
                Wait::ForUnlink,
            ));
        });
    }

    /// The watch thread kills through this walk on a kernel without `cgroup.kill`, and every scope
    /// it watches waits while it walks, so a child still being removed is one look, not a wait.
    #[test]
    fn a_walk_that_cannot_wait_looks_once_at_a_child_being_removed() {
        let dir = tempfile::tempdir().expect("temp");
        let child = dir.path().join("linked");
        std::fs::create_dir(&child).expect("child cgroup");
        let parent = fs::open(dir.path(), DIRECTORY, Mode::empty()).expect("pin the parent");
        let name = Path::new("linked");
        let group = fs::openat(&parent, name, DIRECTORY, Mode::empty()).expect("pin the child");
        let looks = std::cell::Cell::new(0);
        let probe = |_: &OwnedFd| {
            looks.set(looks.get() + 1);
            Ok(false)
        };
        let began = std::time::Instant::now();
        assert!(!collected(
            Some(Errno::NODEV),
            &group,
            parent.as_fd(),
            name,
            &probe,
            Wait::Never
        ));
        assert_eq!(looks.get(), 1);
        assert!(
            began.elapsed() < Duration::from_millis(50),
            "{:?}",
            began.elapsed()
        );
        std::fs::remove_dir(&child).expect("collect the child");
        let gone = |_: &OwnedFd| Ok(true);
        assert!(collected(
            Some(Errno::NODEV),
            &group,
            parent.as_fd(),
            name,
            &gone,
            Wait::Never
        ));
    }

    #[test]
    fn enodev_stays_an_error_if_the_child_is_linked_or_replaced() {
        for change in ["linked", "moved", "replaced"] {
            let dir = tempfile::tempdir().expect("temp");
            let root = dir.path().join("tree");
            let child = root.join("child");
            std::fs::create_dir_all(&child).expect("child cgroup");
            std::fs::write(root.join("cgroup.procs"), "1\n").expect("parent members");
            let members = members_now(
                &root,
                &|procs, _| {
                    if procs != child.join("cgroup.procs") {
                        return bounded_io::text_now(procs);
                    }
                    match change {
                        "linked" => {}
                        "moved" => {
                            std::fs::rename(&child, dir.path().join("moved"))
                                .expect("move the child");
                        }
                        "replaced" => {
                            std::fs::remove_dir(&child).expect("collect the child");
                            std::fs::create_dir(&child).expect("reuse the cgroup name");
                        }
                        _ => unreachable!(),
                    }
                    Err(Errno::NODEV.into())
                },
                &proved_unlinked,
                Wait::ForUnlink,
            );
            let why = members.expect_err("the walk has no proof that the name is empty");
            assert!(
                why.contains("child/cgroup.procs cannot be read"),
                "{change}: {why}"
            );
        }
    }
}
