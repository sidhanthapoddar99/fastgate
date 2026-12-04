//! The regular files seen below a build root before a producer started.

mod contents;
mod namespace;
mod scan;

#[cfg(test)]
mod namespace_tests;
#[cfg(test)]
mod script_tests;

use self::namespace::Namespace;
use self::scan::{Directory, Scan};
use crate::root::check_label;
use crate::{Coarse, GuardedRead, Lease, Refused, Root, Stamp};
use rustix::fs::OFlags;
use rustix::io::Errno;
use std::{
    collections::BTreeMap,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// Root and file metadata sampled before the producer starts.
#[derive(Debug)]
pub struct ArtifactSnapshot {
    root: Root,
    captured_at: Coarse,
    namespace: Namespace,
    stamps: BTreeMap<PathBuf, Stamp>,
    directories: BTreeMap<PathBuf, Directory>,
}

impl ArtifactSnapshot {
    /// Samples a bounded set of regular files without opening their contents. A missing root
    /// has no snapshot. Any file the scan could not observe remains without evidence.
    pub fn capture(path: &Path) -> Result<Option<Self>, Refused> {
        let root = match Root::pin(path) {
            Ok(root) => root,
            Err(Refused::Errno(Errno::NOENT)) => return Ok(None),
            Err(why) => return Err(why),
        };
        let captured_at = Coarse::now();
        let namespace = Namespace::watch(&root)?;
        let collected = Namespace::new()?;
        let Scan {
            stamps,
            directories,
            ..
        } = Scan::capture(&root, &namespace, &collected)?;
        let snapshot = Self {
            root,
            captured_at,
            namespace,
            stamps,
            directories,
        };
        snapshot.verify_namespace()?;
        collected.verify()?;
        Ok(Some(snapshot))
    }

    /// The stamp found before launch. A missing observation gives no evidence of absence,
    /// and a stamp alone gives no evidence of the artifact's bytes.
    pub fn stamp(&self, relative: &Path) -> Option<Stamp> {
        check_label(relative).ok()?;
        self.stamps.get(relative).copied()
    }

    /// Regular files sampled before launch, with paths relative to the pinned root.
    pub fn entries(&self) -> impl Iterator<Item = (&Path, Stamp)> {
        self.stamps
            .iter()
            .map(|(path, stamp)| (path.as_path(), *stamp))
    }

    /// Directory metadata sampled without following links under the pinned build root.
    pub fn directories(&self) -> impl Iterator<Item = (PathBuf, Stamp)> + '_ {
        self.directories.iter().map(|(path, directory)| {
            let absolute = if path.as_os_str().is_empty() {
                self.root.path().to_owned()
            } else {
                self.root.path().join(path)
            };
            (absolute, directory.stamp)
        })
    }

    /// Proves that this exact leaf was absent before launch and remains absent after retirement.
    /// Ordinary changes to its parent's other entries do not change the parent's identity.
    pub fn absent(&self, relative: &Path) -> bool {
        self.prove_absent(relative).is_ok()
    }

    fn prove_absent(&self, relative: &Path) -> Result<(), Refused> {
        check_label(relative)?;
        let parent = relative.parent().ok_or(Refused::NotALabel)?;
        let name = relative.file_name().ok_or(Refused::NotALabel)?;
        let directory = self.directories.get(parent).ok_or(Refused::Changed)?;
        if directory.names.contains(name) {
            return Err(Refused::Changed);
        }
        self.verify_namespace()?;
        let live = self
            .root
            .open(check_label(parent)?, OFlags::PATH | OFlags::DIRECTORY)?;
        let stamp = Stamp::of_on(&live, self.root.mount())?;
        if !directory.stamp.same_stable_directory(&stamp)
            || Stamp::at_on(&live, name.as_bytes(), self.root.mount())
                != Err(Refused::Errno(Errno::NOENT))
        {
            return Err(Refused::Changed);
        }
        self.verify_namespace()
    }

    /// The same directory must still occupy the root path. Cargo can change its entries.
    pub fn verify_root(&self) -> Result<(), Refused> {
        let live = Root::pin(self.root.path())?;
        if self.root.stamp().same_stable_directory(live.stamp()) {
            Ok(())
        } else {
            Err(Refused::Changed)
        }
    }

    /// Hashes the retired file only when its complete stamp matches a stamp settled before
    /// capture. The match establishes that both observations name the same version of the file.
    /// A read without a lease carries the ordinary operational limitation.
    pub fn read_unchanged(
        &self,
        relative: &Path,
        lease: &dyn Lease,
    ) -> Result<GuardedRead, Refused> {
        check_label(relative)?;
        let stamp = self.stamp(relative).ok_or(Refused::Changed)?;
        if !stamp.settled(self.captured_at) {
            return Err(Refused::Unsettled);
        }
        self.verify_path(relative)?;
        if self.root.stat(relative)? != stamp {
            return Err(Refused::Changed);
        }
        let read = self.root.read(relative, lease)?;
        if *read.stamp() != stamp || self.root.stat(relative)? != stamp {
            return Err(Refused::Changed);
        }
        self.verify_path(relative)?;
        Ok(read)
    }

    /// Proves that the watched directories kept their original namespace identities.
    pub fn verify_namespace(&self) -> Result<(), Refused> {
        self.verify_root()?;
        self.namespace.verify()
    }

    fn verify_path(&self, relative: &Path) -> Result<(), Refused> {
        self.verify_namespace()?;
        for dir in relative
            .ancestors()
            .skip(1)
            .take_while(|dir| !dir.as_os_str().is_empty())
        {
            if self.directories.get(dir).map(|directory| directory.stamp)
                != Some(self.root.stat(dir)?)
            {
                return Err(Refused::Changed);
            }
        }
        Ok(())
    }
}
