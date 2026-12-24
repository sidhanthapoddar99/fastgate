//! Reject a cold template if any of its inputs changes while the build can read them.

use super::{input_files, literal_start, named_files, stamps::Stamps};
use crate::spec::Database;
use fastgate_diag::{Diagnostic, codes::db as code};
use rustix::fd::OwnedFd;
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Whether every build finds that its account can watch no more, for the test of that.
#[cfg(feature = "test-fixtures")]
pub(crate) static UNWATCHED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

const CHANGES: WatchFlags = WatchFlags::from_bits_retain(
    WatchFlags::DONT_FOLLOW.bits()
        | WatchFlags::CREATE.bits()
        | WatchFlags::DELETE.bits()
        | WatchFlags::MOVED_FROM.bits()
        | WatchFlags::MOVED_TO.bits()
        | WatchFlags::MOVE_SELF.bits()
        | WatchFlags::DELETE_SELF.bits()
        | WatchFlags::MODIFY.bits()
        | WatchFlags::CLOSE_WRITE.bits()
        | WatchFlags::ATTRIB.bits(),
);

#[derive(Default)]
struct Entries {
    all: bool,
    names: BTreeSet<OsString>,
}

/// How a build learns that an input changed while it ran.
pub(crate) enum Watch {
    Events(Events),
    /// No watch could begin, as when other programs have all that the account may have.
    Stamps(Stamps),
}

impl Watch {
    pub(crate) fn start(db: &Database) -> fastgate_diag::Result<Self> {
        Events::start(db).map_or_else(
            |_| Stamps::before(db).map(Self::Stamps),
            |events| Ok(Self::Events(events)),
        )
    }

    /// Fails when an input of `db` changed since the start.
    pub(crate) fn unchanged(&self, db: &Database) -> fastgate_diag::Result<()> {
        match self {
            Self::Events(events) => events.unchanged(),
            Self::Stamps(before) if before.hold(db)? => Ok(()),
            Self::Stamps(_) => Err(changed()),
        }
    }
}

pub(crate) struct Events {
    fd: OwnedFd,
    entries: BTreeMap<i32, Entries>,
}

impl Events {
    fn start(db: &Database) -> fastgate_diag::Result<Self> {
        let root = &db.project_root;
        #[cfg(feature = "test-fixtures")]
        if UNWATCHED.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(observe(root, rustix::io::Errno::MFILE));
        }
        let mut watch = Self {
            fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)
                .map_err(|e| observe(root, e))?,
            entries: BTreeMap::new(),
        };
        for pattern in &db.inputs {
            let start = root.join(literal_start(pattern));
            watch.path(root, &start)?;
            if std::fs::symlink_metadata(&start).is_ok_and(|m| m.is_dir()) {
                watch.tree(&start)?;
            }
        }
        let input = input_files(root, &db.inputs)?;
        let named = named_files(root, &db.build)?;
        for (_, file) in input.into_iter().chain(named) {
            watch.path(root, &file)?;
            watch.entry(&file)?.all = true;
        }
        Ok(watch)
    }

    fn entry(&mut self, path: &Path) -> fastgate_diag::Result<&mut Entries> {
        let id = inotify::add_watch(&self.fd, path, CHANGES).map_err(|e| observe(path, e))?;
        Ok(self.entries.entry(id).or_default())
    }

    /// Also check replacement of any ancestor while its old inode is still pinned.
    fn path(&mut self, root: &Path, mut child: &Path) -> fastgate_diag::Result<()> {
        while child != root {
            let (Some(parent), Some(name)) = (
                child.parent().filter(|p| p.starts_with(root)),
                child.file_name(),
            ) else {
                return Err(changed());
            };
            self.entry(parent)?.names.insert(name.to_owned());
            child = parent;
        }
        Ok(())
    }

    fn tree(&mut self, directory: &Path) -> fastgate_diag::Result<()> {
        self.entry(directory)?.all = true;
        let entries = std::fs::read_dir(directory).map_err(|e| super::io(directory, &e))?;
        for item in entries {
            let item = item.map_err(|e| super::io(directory, &e))?;
            let ty = item.file_type().map_err(|e| super::io(&item.path(), &e))?;
            if ty.is_dir() {
                self.tree(&item.path())?;
            }
        }
        Ok(())
    }

    fn unchanged(&self) -> fastgate_diag::Result<()> {
        let mut buffer = [MaybeUninit::uninit(); 8192];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        loop {
            let event = match reader.next() {
                Ok(event) => event,
                Err(rustix::io::Errno::AGAIN) => return Ok(()),
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return Err(changed()),
            };
            let Some(watched) = self.entries.get(&event.wd()) else {
                return Err(changed());
            };
            if watched.all
                || event.file_name().is_none_or(|name| {
                    watched
                        .names
                        .contains(std::ffi::OsStr::from_bytes(name.to_bytes()))
                })
            {
                return Err(changed());
            }
        }
    }
}

fn changed() -> Box<Diagnostic> {
    Diagnostic::error(
        &code::TEMPLATE_FAILED,
        "a template input changed while the build could read it, or its stability could not be verified",
    ).boxed()
}

fn observe(path: &Path, error: rustix::io::Errno) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::TEMPLATE_FAILED,
        format!(
            "could not watch template inputs at {}: {error}",
            path.display()
        ),
    )
    .boxed()
}
