//! Inotify directory watches that survive atomic replacement of individual files.

use super::snapshot::{Checkout, Paths, Snapshot};
use rustix::fd::{AsRawFd, OwnedFd};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const WATCH: WatchFlags = WatchFlags::MODIFY
    .union(WatchFlags::CLOSE_WRITE)
    .union(WatchFlags::ATTRIB)
    .union(WatchFlags::CREATE)
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::MOVE_SELF)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::ONLYDIR);

const LOST: ReadFlags = ReadFlags::QUEUE_OVERFLOW
    .union(ReadFlags::IGNORED)
    .union(ReadFlags::MOVE_SELF)
    .union(ReadFlags::DELETE_SELF)
    .union(ReadFlags::UNMOUNT);

const MAX_EVENTS: usize = 4096;

pub(super) struct Events {
    fd: OwnedFd,
    parents: BTreeMap<i32, PathBuf>,
    directories: BTreeSet<PathBuf>,
}

#[derive(Default)]
pub(super) struct Read {
    pub(super) paths: BTreeSet<String>,
    pub(super) lost: bool,
}

impl Events {
    pub(super) fn start(checkout: &Checkout, paths: &Paths, cap: usize) -> Option<Self> {
        let parents = parents(paths, cap)?;
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).ok()?;
        let mut events = Self {
            fd,
            parents: BTreeMap::new(),
            directories: parents.iter().map(|parent| (*parent).to_owned()).collect(),
        };
        for parent in parents {
            events.add(checkout, parent)?;
        }
        Some(events)
    }

    fn add(&mut self, checkout: &Checkout, parent: &Path) -> Option<()> {
        let folder = checkout.directory(parent).ok()?;
        // Resolve the inotify watch from the pinned directory handle, not a mutable path.
        let alias = format!("/proc/self/fd/{}", folder.as_raw_fd());
        let id = inotify::add_watch(&self.fd, alias.as_str(), WATCH).ok()?;
        self.parents
            .insert(id, parent.to_owned())
            .is_none()
            .then_some(())
    }

    pub(super) fn drain(&self, tracked: &Snapshot) -> Read {
        let mut read = Read::default();
        let mut buffer = [MaybeUninit::uninit(); 8192];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        for _ in 0..MAX_EVENTS {
            match reader.next() {
                Ok(event) if event.events().intersects(LOST) => break,
                Ok(event) => {
                    self.record(&event, tracked, &mut read);
                    if read.lost {
                        break;
                    }
                }
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => return read,
                Err(_) => break,
            }
        }
        // Drop the event source on an overflow, a stale watch, or a sustained event flood.
        read.lost = true;
        read
    }

    fn record(&self, event: &inotify::Event<'_>, tracked: &Snapshot, read: &mut Read) {
        let Some((parent, name)) = self.parents.get(&event.wd()).zip(event.file_name()) else {
            return;
        };
        let path = parent.join(OsStr::from_bytes(name.to_bytes()));
        // Moving an outer directory can silently move a watch on an inner directory with it.
        if self.directories.contains(&path) {
            read.lost = true;
        }
        if let Some((tracked_name, _)) = path.to_str().and_then(|name| tracked.get_key_value(name))
        {
            read.paths.insert(tracked_name.clone());
        }
    }
}

fn parents(paths: &Paths, cap: usize) -> Option<BTreeSet<&Path>> {
    let mut parents = BTreeSet::new();
    for path in paths {
        for parent in Path::new(path).ancestors().skip(1) {
            parents.insert(parent);
            if parents.len() > cap {
                return None;
            }
        }
    }
    Some(parents)
}
