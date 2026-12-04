//! Captures complete names in each verified directory without reading artifact contents.

use super::Namespace;
use crate::root::{check_label, open_below};
use crate::{Kind, Refused, Root, Stamp};
use rustix::fd::{BorrowedFd, OwnedFd};
use rustix::fs::{Dir, OFlags};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
};

const ENTRY_BUDGET: usize = 32_768;
const LABEL_BYTES: usize = 4095;
const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY);

#[derive(Debug)]
pub(super) struct Directory {
    pub stamp: Stamp,
    pub names: BTreeSet<OsString>,
}

pub(super) struct Scan<'a> {
    mount: u64,
    remaining: usize,
    namespace: &'a Namespace,
    collected: &'a Namespace,
    pub stamps: BTreeMap<PathBuf, Stamp>,
    pub directories: BTreeMap<PathBuf, Directory>,
}

impl<'a> Scan<'a> {
    pub(super) fn capture(
        root: &Root,
        namespace: &'a Namespace,
        collected: &'a Namespace,
    ) -> Result<Self, Refused> {
        let mut scan = Self {
            mount: root.mount(),
            remaining: ENTRY_BUDGET,
            namespace,
            collected,
            stamps: BTreeMap::new(),
            directories: BTreeMap::new(),
        };
        let folder = root.open(b"", DIRECTORY)?;
        collected.watch_entries(&folder)?;
        scan.directory(folder, PathBuf::new(), *root.stamp(), 0)?;
        Ok(scan)
    }

    fn directory(
        &mut self,
        folder: OwnedFd,
        prefix: PathBuf,
        expected: Stamp,
        depth: usize,
    ) -> Result<(), Refused> {
        if Stamp::of_on(&folder, self.mount)? != expected {
            return Err(Refused::Changed);
        }
        let mut directory = Dir::new(folder).map_err(Refused::Errno)?;
        let mut names = BTreeSet::new();
        while let Some(entry) = directory.read() {
            let entry = entry.map_err(Refused::Errno)?;
            let name = entry.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1).ok_or(Refused::Incomplete)?;
            let filename = OsStr::from_bytes(name);
            if !names.insert(filename.to_owned()) {
                return Err(Refused::Changed);
            }
            let label = prefix.join(filename);
            if label.as_os_str().len() <= LABEL_BYTES && check_label(&label).is_ok() {
                self.entry(directory.fd().map_err(Refused::Errno)?, name, label, depth)?;
            }
        }
        if Stamp::of_on(directory.fd().map_err(Refused::Errno)?, self.mount)? != expected {
            return Err(Refused::Changed);
        }
        self.directories.insert(
            prefix,
            Directory {
                stamp: expected,
                names,
            },
        );
        Ok(())
    }

    fn entry(
        &mut self,
        parent: BorrowedFd<'_>,
        name: &[u8],
        label: PathBuf,
        depth: usize,
    ) -> Result<(), Refused> {
        let Ok(stamp) = Stamp::at_on(parent, name, self.mount) else {
            return Ok(());
        };
        if stamp.kind() == Kind::File {
            self.stamps.insert(label, stamp);
        } else if stamp.kind() == Kind::Directory && depth < fastgate_tree::MAX_DEPTH {
            let child = open_below(parent, name, DIRECTORY)?;
            self.namespace.watch_directory(&child)?;
            self.collected.watch_entries(&child)?;
            // Bind the watched handle to the original name after the watch was installed.
            if Stamp::at_on(parent, name, self.mount)? != stamp {
                return Err(Refused::Changed);
            }
            self.directory(child, label, stamp, depth + 1)?;
        }
        Ok(())
    }
}
