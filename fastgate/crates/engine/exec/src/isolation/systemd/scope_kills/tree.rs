//! The check at the end of a run that nothing below its unit was killed for memory, and the
//! mount setting it relies on: a slice's `memory.events` counts the kills of every cgroup below it.

use super::{LEFT, Left, SCOPES, kills_now, oomd_marked, pin, unreadable};
use crate::isolation::systemd::cgroup;
use fastgate_base::sync::lock;
use rustix::fd::OwnedFd;
use rustix::fs::{Dir, FileType, Mode, OFlags, openat};
use rustix::io::Errno;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The most cgroups a run's tree is searched through for systemd-oomd marks.
const TREE_LIMIT: usize = 4096;

/// Why no pass of a run whose unit is the slice at `dir` may be stored, if a process anywhere
/// below the slice was killed for memory: the kernel's count over the whole tree, the marks
/// systemd-oomd left on the slice or on any cgroup still below it, and the marks this process's
/// watch saw on scopes below it, which outlive those scopes. systemd-oomd marks only the cgroup it
/// kills, so the slice's own marks alone would miss a scope it killed. An error where any of them
/// cannot be read.
pub(crate) fn memory_kills_below(dir: &Path) -> Result<Option<String>, String> {
    counts_below()?;
    let root = pin(dir)?;
    let kills = {
        let root = root.try_clone().map_err(|e| unreadable(dir, &e))?;
        fastgate_base::bounded_io::with_deadline(move || kills_now(&root))
            .map_err(|e| unreadable(dir, &e))?
    };
    if kills > 0 {
        return Ok(Some(format!(
            "the kernel killed {kills} process(es) for memory under {}",
            dir.display()
        )));
    }
    if let Some(marked) = marked_tree(dir, root)? {
        return Ok(Some(oomd_killed(&marked)));
    }
    if let Some(marked) = marked_below(dir)? {
        return Ok(Some(oomd_killed(&marked)));
    }
    Ok(None)
}

fn oomd_killed(dir: &Path) -> String {
    format!("systemd-oomd killed processes in {}", dir.display())
}

/// The first cgroup at or below the pinned `root` that systemd-oomd marked. A cgroup removed
/// while the tree is read is passed over: its marks went with it, and only a pin taken earlier,
/// such as the watch's, could still show them.
fn marked_tree(dir: &Path, root: OwnedFd) -> Result<Option<PathBuf>, String> {
    let top = dir.to_owned();
    fastgate_base::bounded_io::with_deadline(move || {
        let mut queue = vec![(top, root)];
        let mut seen = 0usize;
        while let Some((dir, fd)) = queue.pop() {
            seen += 1;
            if seen > TREE_LIMIT {
                return Err(io::Error::other(format!(
                    "more than {TREE_LIMIT} cgroups are below the run's unit"
                )));
            }
            if oomd_marked(&fd, &dir).map_err(io::Error::other)? {
                return Ok(Some(dir));
            }
            let entries = match Dir::read_from(&fd) {
                Ok(entries) => entries,
                Err(_) if cgroup::unlinked(&fd)? => continue,
                Err(e) => return Err(e.into()),
            };
            for entry in entries {
                let entry = entry?;
                let Ok(name) = entry.file_name().to_str() else {
                    continue;
                };
                if !matches!(entry.file_type(), FileType::Directory | FileType::Unknown)
                    || matches!(name, "." | "..")
                {
                    continue;
                }
                // Opened for reading, because its marks and entries are read through it.
                let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                match openat(&fd, name, flags, Mode::empty()) {
                    Ok(child) => queue.push((dir.join(name), child)),
                    Err(Errno::NOENT | Errno::NODEV | Errno::NOTDIR) => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(None)
    })
    .map_err(|e| {
        format!(
            "the systemd-oomd marks below {} could not be read: {e}",
            dir.display()
        )
    })
}

/// A scope below `dir` that systemd-oomd marked, as far as this process's watch saw: the marks
/// of each scope it still watches, read now, and what it kept of each scope it dropped. A mark it
/// could not read on a dropped scope is an error.
pub(super) fn marked_below(dir: &Path) -> Result<Option<PathBuf>, String> {
    marked_below_after(dir, || {})
}

/// As [`marked_below`], with `between` run after the watched scopes are listed and before what the
/// watch kept is read. That order is what keeps a scope from slipping between the two reads: the
/// watch keeps a removed scope's marks before it drops the scope from the list.
pub(super) fn marked_below_after(
    dir: &Path,
    between: impl FnOnce(),
) -> Result<Option<PathBuf>, String> {
    let watched: Vec<_> = lock(&SCOPES)
        .iter()
        .filter(|scope| scope.dir.starts_with(dir))
        .cloned()
        .collect();
    between();
    let left: Vec<_> = lock(&LEFT)
        .iter()
        .filter(|left| left.dir().starts_with(dir))
        .cloned()
        .collect();
    let mut unread = None;
    for left in left {
        match left {
            Left::Marked(marked) => return Ok(Some(marked)),
            Left::Unread(_, why) => unread = unread.or(Some(why)),
        }
    }
    for scope in watched {
        match oomd_marked(&scope.fd, &scope.dir) {
            Ok(true) => return Ok(Some(scope.dir.clone())),
            Ok(false) => {}
            Err(why) => unread = unread.or(Some(why)),
        }
    }
    unread.map_or(Ok(None), Err)
}

/// Fails unless a slice's `memory.events` counts the OOM kills in the cgroups below it, which is
/// how a collected scope's kills are read. A cgroup2 mount with `memory_localevents` counts each
/// cgroup's own only.
pub(crate) fn counts_below() -> Result<(), String> {
    static MOUNT: OnceLock<Result<(), String>> = OnceLock::new();
    MOUNT
        .get_or_init(|| {
            let text = fastgate_base::bounded_io::text(Path::new("/proc/self/mountinfo"))
                .map_err(|e| format!("/proc/self/mountinfo could not be read: {e}"))?;
            hierarchical(&text)
        })
        .clone()
}

pub(super) fn hierarchical(mountinfo: &str) -> Result<(), String> {
    // The last mount at a point is the one in view.
    let options = mountinfo
        .lines()
        .rev()
        .find_map(|line| {
            let (mount, filesystem) = line.split_once(" - ")?;
            let point = mount.split(' ').nth(4)?;
            let mut filesystem = filesystem.split(' ');
            (point == cgroup::ROOT && filesystem.next()? == "cgroup2")
                .then(|| filesystem.nth(1).unwrap_or_default())
        })
        .ok_or_else(|| format!("no cgroup2 mount was found at {}", cgroup::ROOT))?;
    if options
        .split(',')
        .any(|option| option == "memory_localevents")
    {
        return Err(format!(
            "the cgroup2 mount at {} counts memory events locally (memory_localevents), so a \
             slice does not count the OOM kills of its scopes",
            cgroup::ROOT
        ));
    }
    Ok(())
}
