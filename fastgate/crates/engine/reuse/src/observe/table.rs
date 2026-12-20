//! The names that existed at arming, what was seen on each, and the verdict at the end.

use std::{
    collections::HashMap,
    ffi::{CStr, OsStr, OsString},
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::PathBuf,
};

use rustix::fs::inotify::ReadFlags;

use super::{Gap, Observed};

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
}

/// Watched folders by watch descriptor.
#[derive(Debug, Default)]
pub(super) struct Table {
    pub(super) folders: HashMap<i32, Folder>,
    pub(super) wide: bool,
    /// The first folder whose watch stopped covering the original path.
    broken: Option<i32>,
    /// Why events were lost, the first cause only.
    lost: Option<String>,
}

impl Table {
    pub(super) fn lose(&mut self, why: String) {
        self.lost.get_or_insert(why);
    }

    /// Takes one event. A name that did not exist at arming is dropped at once, so a run's
    /// scratch files cannot grow this table.
    pub(super) fn record(&mut self, wd: i32, mask: ReadFlags, name: Option<&CStr>) {
        if mask.contains(ReadFlags::QUEUE_OVERFLOW) {
            return self.lose("the kernel's event queue overflowed".to_owned());
        }
        if self.wide
            && mask.intersects(
                ReadFlags::MOVE_SELF
                    | ReadFlags::DELETE_SELF
                    | ReadFlags::IGNORED
                    | ReadFlags::UNMOUNT,
            )
        {
            self.broken.get_or_insert(wd);
            return;
        }
        let Some(name) = name.filter(|_| !mask.contains(ReadFlags::ISDIR)) else {
            return;
        };
        let name = OsStr::from_bytes(name.to_bytes());
        let Some(seen) = self
            .folders
            .get_mut(&wd)
            .and_then(|folder| folder.files.get_mut(name))
        else {
            return;
        };
        seen.opened = true;
        seen.read |= mask.intersects(ReadFlags::ACCESS | ReadFlags::CLOSE_NOWRITE);
    }

    /// One `stat` per opened name. A regular file whose change time is before `observed.before`
    /// is stable. Anything else (missing, not a regular file, a failed `stat`, a later change
    /// time) is changed when a read was seen. The change time alone decides: a rename or a link
    /// moves the change time of the file it places, so a name that now holds another file shows
    /// a change time inside the run. Inode numbers are never compared, because on some mounts the
    /// listing and `stat` give different numbers for the same file.
    pub(super) fn conclude(self, observed: &mut Observed) {
        let before = observed.before;
        if let Some(wd) = self.broken {
            observed.gaps.push(Gap::Folder {
                folder: self
                    .folders
                    .get(&wd)
                    .map(|folder| folder.path.clone())
                    .unwrap_or_default(),
                why: "a folder moved, was removed or lost its watch during the audit".into(),
            });
        }
        for folder in self.folders.into_values() {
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
        }
        if let Some(why) = self.lost {
            observed.gaps.push(Gap::Lost(why));
        }
    }
}
