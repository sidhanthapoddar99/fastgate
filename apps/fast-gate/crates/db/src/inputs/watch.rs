//! Reject a cold template if any of its inputs changes while the build can read them.

use super::{input_files, literal_start, named_files};
use crate::spec::Database;
use fast_gate_diag::{Diagnostic, codes::db as code};
use rustix::fd::OwnedFd;
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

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

pub(crate) struct Watch {
    fd: OwnedFd,
    entries: BTreeMap<i32, Entries>,
}

impl Watch {
    pub(crate) fn start(db: &Database) -> fast_gate_diag::Result<Self> {
        let root = &db.project_root;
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
        let named = named_files(root, &db.build);
        for (_, file) in input.into_iter().chain(named) {
            watch.path(root, &file)?;
            watch.entry(&file)?.all = true;
        }
        Ok(watch)
    }

    fn entry(&mut self, path: &Path) -> fast_gate_diag::Result<&mut Entries> {
        let id = inotify::add_watch(&self.fd, path, CHANGES).map_err(|e| observe(path, e))?;
        Ok(self.entries.entry(id).or_default())
    }

    /// Also check replacement of any ancestor while its old inode is still pinned.
    fn path(&mut self, root: &Path, mut child: &Path) -> fast_gate_diag::Result<()> {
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

    fn tree(&mut self, directory: &Path) -> fast_gate_diag::Result<()> {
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

    pub(crate) fn unchanged(&self) -> fast_gate_diag::Result<()> {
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
    Box::new(Diagnostic::error(
        &code::TEMPLATE_FAILED,
        "a template input changed while the build could read it, or its stability could not be verified",
    ))
}

fn observe(path: &Path, error: rustix::io::Errno) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::TEMPLATE_FAILED,
        format!(
            "could not watch template inputs at {}: {error}",
            path.display()
        ),
    ))
}
