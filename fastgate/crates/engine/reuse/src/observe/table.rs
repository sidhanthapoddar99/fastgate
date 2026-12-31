//! The names that existed at arming, what was seen on each, and the verdict at the end.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::{CStr, OsStr, OsString},
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::PathBuf,
};

use rustix::fs::inotify::ReadFlags;

use super::{Gap, Observed, linux::Cleanup};

/// One regular file listed at arming. The bits only ever turn on, so the order of events is never
/// needed.
#[derive(Debug, Default)]
pub(super) struct Seen {
    opened: bool,
    read: bool,
}

#[derive(Debug)]
pub(super) struct Folder {
    pub(super) path: PathBuf,
    pub(super) files: HashMap<OsString, Seen>,
    /// Direct child directory names that existed at arming.
    pub(super) dirs: HashSet<OsString>,
    /// The names that came and did not go again, `None` where only single files are watched.
    pub(super) came: Option<BTreeSet<OsString>>,
    /// Whether this folder itself was opened as a directory during the run.
    pub(super) listed: bool,
    /// Direct existing child directories opened as directories during the run.
    pub(super) listed_children: BTreeSet<OsString>,
}

/// Identifies one watched folder across the observer's inotify queues. Watch descriptors repeat
/// between instances, so the queue index disambiguates them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct WatchKey {
    pub(super) queue: u8,
    pub(super) wd: i32,
}

/// Watched folders by queue and watch descriptor.
#[derive(Debug, Default)]
pub(super) struct Table {
    pub(super) folders: HashMap<WatchKey, Folder>,
    pub(super) wide: bool,
    pub(super) cleanup: Cleanup,
    /// A child can lose its watch before the parent tells us which output was removed.
    missing: BTreeSet<WatchKey>,
    /// While `walk` lists folders that are already watched, ignore directory-read events so our
    /// own `read_dir` calls never mark folders as listed, while keeping CREATE/MOVED/file events.
    pub(super) ignoring_dir_reads: bool,
    /// The first folder whose watch stopped covering the original path.
    broken: Option<WatchKey>,
    /// Why events were lost, the first cause only.
    lost: Option<String>,
}

impl Table {
    pub(super) fn lose(&mut self, why: String) {
        self.lost.get_or_insert(why);
    }

    /// Takes one event. A name that did not exist at arming is kept only while it is there, so a
    /// run's scratch files cannot grow this table.
    pub(super) fn record(&mut self, queue: u8, wd: i32, mask: ReadFlags, name: Option<&CStr>) {
        if mask.contains(ReadFlags::QUEUE_OVERFLOW) {
            return self.lose(super::QUEUE_OVERFLOW.to_owned());
        }
        let key = WatchKey { queue, wd };
        if self.wide && self.listing_event(key, mask, name) {
            return;
        }
        let Some(folder) = self.folders.get_mut(&key) else {
            return;
        };
        // Only ACCESS|ISDIR means the folder's entries were read (`getdents`/`read_dir`); plain
        // `open(O_DIRECTORY)` (e.g. `openat` or `realpath`) emits OPEN|ISDIR without listing.
        let dir_read = mask.contains(ReadFlags::ISDIR | ReadFlags::ACCESS);
        let Some(name) = name else {
            if dir_read && folder.came.is_some() && !self.ignoring_dir_reads {
                folder.listed = true;
            }
            return;
        };
        let name = OsStr::from_bytes(name.to_bytes());
        // Check regular files recorded at arming first: a file replaced by a directory during
        // the run must still update `seen` so `conclude` reports it in `changed`.
        if let Some(seen) = folder.files.get_mut(name) {
            // A write alone tells nothing that a later `stat` does not.
            if !mask.intersects(ReadFlags::OPEN | ReadFlags::ACCESS | ReadFlags::CLOSE_NOWRITE) {
                return;
            }
            seen.opened = true;
            seen.read |= mask.intersects(ReadFlags::ACCESS | ReadFlags::CLOSE_NOWRITE);
            return;
        }
        if dir_read {
            if folder.came.is_some() && !self.ignoring_dir_reads && folder.dirs.contains(name) {
                folder.listed_children.insert(name.to_owned());
            }
            return;
        }
        let came = folder.came.as_mut();
        if mask.intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO) {
            came.map(|came| came.insert(name.to_owned()));
        } else if mask.intersects(ReadFlags::DELETE | ReadFlags::MOVED_FROM) {
            came.map(|came| came.remove(name));
        }
    }

    fn listing_event(&mut self, key: WatchKey, mask: ReadFlags, name: Option<&CStr>) -> bool {
        if mask.intersects(ReadFlags::MOVE_SELF | ReadFlags::UNMOUNT) {
            self.broken.get_or_insert(key);
        } else if mask.intersects(ReadFlags::DELETE_SELF | ReadFlags::IGNORED) {
            self.missing.insert(key);
        } else if mask.intersects(
            ReadFlags::CREATE | ReadFlags::DELETE | ReadFlags::MOVED_FROM | ReadFlags::MOVED_TO,
        ) {
            let allowed = self
                .folders
                .get(&key)
                .zip(name)
                .is_some_and(|(folder, name)| self.cleanup.accepts(&folder.path, mask, name));
            if !allowed {
                self.broken.get_or_insert(key);
            }
        } else {
            return false;
        }
        true
    }

    /// One `stat` per opened name. A regular file whose change time is before `observed.before`
    /// is stable. Anything else (missing, not a regular file, a failed `stat`, a later change
    /// time) is changed when a read was seen. The change time alone decides: a rename or a link
    /// moves the change time of the file it places, so a name that now holds another file shows
    /// a change time inside the run. Inode numbers are never compared, because on some mounts the
    /// listing and `stat` give different numbers for the same file.
    pub(super) fn conclude(self, observed: &mut Observed) -> Cleanup {
        let before = observed.before;
        let missing = self.missing.into_iter().find(|wd| {
            self.folders
                .get(wd)
                .is_none_or(|f| !self.cleanup.removed(&f.path))
        });
        if let Some(wd) = self.broken.or(missing) {
            observed.gaps.push(Gap::Folder {
                folder: self
                    .folders
                    .get(&wd)
                    .map(|folder| folder.path.clone())
                    .unwrap_or_default(),
                why: "a folder moved, was removed or lost its watch during the audit".into(),
            });
        }
        observed.watched_dirs.reserve(self.folders.len());
        for folder in self.folders.into_values() {
            let track = folder.came.is_some();
            if folder.listed {
                observed.listed.insert(folder.path.clone());
            }
            for child in folder.listed_children {
                observed.listed.insert(folder.path.join(child));
            }
            let came = folder.came.into_iter().flatten();
            observed
                .came
                .extend(came.map(|name| folder.path.join(name)));
            for (name, seen) in folder.files.into_iter().filter(|(_, seen)| seen.opened) {
                let path = folder.path.join(name);
                let unchanged = fs::symlink_metadata(&path).is_ok_and(|meta| {
                    meta.file_type().is_file() && (meta.ctime(), meta.ctime_nsec()) < before
                });
                if unchanged {
                    observed.stable.insert(path);
                } else if seen.read {
                    observed.changed.insert(path);
                }
            }
            if track {
                observed.watched_dirs.push(folder.path);
            }
        }
        if let Some(why) = self.lost {
            observed.gaps.push(Gap::Lost(why));
        }
        self.cleanup
    }
}
