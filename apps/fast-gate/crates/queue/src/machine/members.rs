//! Read-only process membership of a cgroup tree.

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
    let owned = dir.to_owned();
    crate::bounded_io::with_deadline(move || {
        members_now(&owned, &|_, group| {
            crate::bounded_io::text_at(group, Path::new("cgroup.procs"))
        })
        .map_err(io::Error::other)
    })
    .map_err(|e| format!("{} could not be scanned: {e}", dir.display()))
}

fn members_now(
    dir: &Path,
    read: &impl Fn(&Path, &OwnedFd) -> io::Result<String>,
) -> Result<BTreeSet<u32>, String> {
    let mut out = BTreeSet::new();
    walk(CWD, dir, dir, &mut out, read)?;
    Ok(out)
}

fn walk(
    parent: BorrowedFd<'_>,
    name: &Path,
    dir: &Path,
    out: &mut BTreeSet<u32>,
    read: &impl Fn(&Path, &OwnedFd) -> io::Result<String>,
) -> Result<(), String> {
    let group = match fs::openat(parent, name, DIRECTORY, Mode::empty()) {
        Ok(group) => group,
        Err(Errno::NOENT) => return Ok(()),
        Err(e) => return Err(format!("{} cannot be opened: {e}", dir.display())),
    };
    let procs = dir.join("cgroup.procs");
    let text = match read(&procs, &group) {
        Ok(text) => text,
        Err(e) if collected(Errno::from_io_error(&e), &group, parent, name) => return Ok(()),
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
        Err(e) if collected(Some(e), &group, parent, name) => return Ok(()),
        Err(e) => return Err(format!("{} cannot be listed: {e}", dir.display())),
    };
    walk_children(&group, dir, entries, out, read)
}

/// A read failure can be ignored once the exact pinned cgroup is unlinked and no replacement
/// occupies its name under the pinned parent. A linked or unreadable pin proves nothing.
fn collected(error: Option<Errno>, group: &OwnedFd, parent: BorrowedFd<'_>, name: &Path) -> bool {
    matches!(error, Some(Errno::NODEV | Errno::NOENT))
        && fast_gate_process::cgroup::unlinked(group)
        && matches!(
            fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW),
            Err(Errno::NOENT)
        )
}

fn walk_children(
    group: &OwnedFd,
    dir: &Path,
    entries: Dir,
    out: &mut BTreeSet<u32>,
    read: &impl Fn(&Path, &OwnedFd) -> io::Result<String>,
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
            walk(group.as_fd(), name, &child, out, read)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_that_is_gone_holds_nothing_and_one_that_cannot_be_read_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(members(&dir.path().join("gone")), Ok(BTreeSet::new()));
        let fake = dir.path().join("cg");
        std::fs::create_dir_all(fake.join("child")).expect("folders");
        std::fs::write(fake.join("cgroup.procs"), "1\n").expect("write");
        assert!(members(&fake).is_err(), "a child with no cgroup.procs");
        std::fs::write(fake.join("child/cgroup.procs"), "2\nx\n").expect("write");
        assert!(members(&fake).is_err(), "a line that is no process ID");
        std::fs::write(fake.join("child/cgroup.procs"), "2\n3\n").expect("write");
        assert_eq!(members(&fake), Ok(BTreeSet::from([1, 2, 3])));
    }

    #[test]
    fn enodev_from_an_unlinked_child_leaves_the_other_members() {
        let dir = tempfile::tempdir().expect("temp");
        let child = dir.path().join("gone");
        std::fs::create_dir(&child).expect("child cgroup");
        std::fs::write(dir.path().join("cgroup.procs"), "1\n").expect("parent members");
        let sibling = dir.path().join("sibling");
        std::fs::create_dir(&sibling).expect("sibling cgroup");
        std::fs::write(sibling.join("cgroup.procs"), "2\n").expect("sibling members");
        let members = members_now(dir.path(), &|procs, _| {
            if procs == child.join("cgroup.procs") {
                std::fs::remove_dir(&child).expect("collect the child during its read");
                return Err(rustix::io::Errno::NODEV.into());
            }
            crate::bounded_io::text_now(procs)
        });
        assert_eq!(members, Ok(BTreeSet::from([1, 2])));
    }

    #[test]
    fn enodev_stays_an_error_if_the_child_is_linked_or_replaced() {
        for change in ["linked", "moved", "replaced"] {
            let dir = tempfile::tempdir().expect("temp");
            let root = dir.path().join("tree");
            let child = root.join("child");
            std::fs::create_dir_all(&child).expect("child cgroup");
            std::fs::write(root.join("cgroup.procs"), "1\n").expect("parent members");
            let members = members_now(&root, &|procs, _| {
                if procs != child.join("cgroup.procs") {
                    return crate::bounded_io::text_now(procs);
                }
                match change {
                    "linked" => {}
                    "moved" => {
                        std::fs::rename(&child, dir.path().join("moved")).expect("move the child");
                    }
                    "replaced" => {
                        std::fs::remove_dir(&child).expect("collect the child");
                        std::fs::create_dir(&child).expect("reuse the cgroup name");
                    }
                    _ => unreachable!(),
                }
                Err(Errno::NODEV.into())
            });
            let why = members.expect_err("the walk has no proof that the name is empty");
            assert!(
                why.contains("child/cgroup.procs cannot be read"),
                "{change}: {why}"
            );
        }
    }
}
