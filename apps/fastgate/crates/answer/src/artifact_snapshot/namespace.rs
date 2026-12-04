//! Watches changes to the directory handles that gave a Cargo target its name.

use crate::{Refused, Root};
use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;
use std::{cell::Cell, mem::MaybeUninit};

#[derive(Debug)]
pub(super) struct Namespace {
    events: OwnedFd,
    lost: Cell<bool>,
}

impl Namespace {
    pub(super) fn new() -> Result<Self, Refused> {
        let events =
            inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).map_err(Refused::Errno)?;
        Ok(Self {
            events,
            lost: Cell::new(false),
        })
    }

    pub(super) fn watch(root: &Root) -> Result<Self, Refused> {
        let namespace = Self::new()?;
        let mut parents: Vec<_> = root.path().ancestors().skip(1).collect();
        parents.reverse();
        for parent in parents {
            namespace.watch_directory(Root::pin(parent)?.fd())?;
        }
        namespace.watch_directory(root.fd())?;
        Ok(namespace)
    }

    pub(super) fn watch_directory(&self, directory: impl AsFd) -> Result<(), Refused> {
        self.add(
            directory,
            WatchFlags::MOVE_SELF | WatchFlags::DELETE_SELF | WatchFlags::ATTRIB,
        )
    }

    pub(super) fn watch_entries(&self, directory: impl AsFd) -> Result<(), Refused> {
        self.add(
            directory,
            WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MOVED_FROM | WatchFlags::MOVED_TO,
        )
    }

    fn add(&self, directory: impl AsFd, flags: WatchFlags) -> Result<(), Refused> {
        // This is the procfs name of our own held descriptor, so a concurrent path
        // substitution cannot bind the watch to an unrelated directory.
        let path = format!("/proc/self/fd/{}", directory.as_fd().as_raw_fd());
        inotify::add_watch(&self.events, path, flags | WatchFlags::ONLYDIR)
            .map_err(Refused::Errno)?;
        Ok(())
    }

    pub(super) fn verify(&self) -> Result<(), Refused> {
        if self.lost.get() {
            return Err(Refused::Changed);
        }
        let mut buffer = [MaybeUninit::uninit(); 512];
        let mut events = inotify::Reader::new(&self.events, &mut buffer);
        loop {
            match events.next() {
                Err(Errno::AGAIN) => return Ok(()),
                Err(Errno::INTR) => continue,
                Err(why) => {
                    self.lost.set(true);
                    return Err(Refused::Errno(why));
                }
                // A named attribute event reports a metadata change to a child of a watched
                // directory, a file or a directory (which adds ISDIR). It changes neither the
                // watched directory's identity nor its child names. Every directory the
                // evidence depends on has its own watch, which reports its own attribute
                // change with no name, so such a change still breaks the namespace below.
                Ok(event)
                    if event.file_name().is_some()
                        && event.events().difference(ReadFlags::ISDIR) == ReadFlags::ATTRIB =>
                {
                    continue;
                }
                // A directory event, watch loss or overflow breaks namespace evidence.
                Ok(_) => {
                    self.lost.set(true);
                    return Err(Refused::Changed);
                }
            }
        }
    }
}
