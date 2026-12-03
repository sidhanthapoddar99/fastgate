//! The listing of a folder: its names and kinds, sorted for the portable answer and in the
//! kernel's own order, with inode numbers and offsets, for the raw one.

use crate::probe::Probe;
use crate::root::check_label;
use crate::{Kind, Refused, Root, Stamp};
use rustix::fs::{Dir, OFlags};
use std::path::Path;

/// One entry as the kernel returned it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    name: Vec<u8>,
    kind: Option<Kind>,
    inode: u64,
    offset: i64,
}

impl Entry {
    pub fn name(&self) -> &[u8] {
        &self.name
    }

    /// The entry's kind, or `None` when the file system did not say (`DT_UNKNOWN`).
    pub fn kind(&self) -> Option<Kind> {
        self.kind
    }

    pub fn inode(&self) -> u64 {
        self.inode
    }

    /// The opaque position cookie the kernel gave after this entry.
    pub fn offset(&self) -> i64 {
        self.offset
    }

    #[cfg(test)]
    fn new(name: &str, kind: Kind, inode: u64, offset: i64) -> Self {
        let name = name.as_bytes().to_vec();
        Self {
            name,
            kind: Some(kind),
            inode,
            offset,
        }
    }
}

/// A folder's entries, read between two equal, settled stamps of the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    stamp: Stamp,
    entries: Vec<Entry>,
}

impl Listing {
    /// The folder's stamp, the same before and after the entries were read.
    pub fn stamp(&self) -> &Stamp {
        &self.stamp
    }

    /// Every entry in the order the kernel returned it, `.` and `..` included, with inode
    /// numbers and offsets: what a run could observe.
    pub fn raw(&self) -> &[Entry] {
        &self.entries
    }

    /// The names and kinds sorted bytewise, without `.` and `..`: the part of a listing that does
    /// not depend on the order a file system keeps, its inode numbers or its offsets.
    pub fn portable(&self) -> Vec<(&[u8], Option<Kind>)> {
        let mut names: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| !matches!(entry.name.as_slice(), b"." | b".."))
            .map(|entry| (entry.name.as_slice(), entry.kind))
            .collect();
        names.sort_unstable();
        names
    }
}

impl Root {
    /// The listing of the folder at `label`. The clock must have passed the folder's ctime before
    /// its entries are read, so a name added or removed during the read moves its stamp; the
    /// listing is refused when the stamp moved or had not settled.
    pub fn list(&self, label: &Path) -> Result<Listing, Refused> {
        listed(self, label, &Probe::LIVE)
    }
}

fn listed(root: &Root, label: &Path, probe: &Probe<'_>) -> Result<Listing, Refused> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY;
    let folder = root.open(check_label(label)?, flags)?;
    let first = Stamp::of_on(&folder, root.mount())?;
    if !first.settled((probe.coarse)()) {
        return Err(Refused::Unsettled);
    }
    let mut dir = Dir::new(folder).map_err(Refused::Errno)?;
    let entries = entries(&mut dir)?;
    (probe.between)();
    let second = Stamp::of_on(dir.fd().map_err(Refused::Errno)?, root.mount())?;
    if second != first {
        return Err(Refused::Changed);
    }
    Ok(Listing {
        stamp: second,
        entries,
    })
}

fn entries(dir: &mut Dir) -> Result<Vec<Entry>, Refused> {
    let mut entries = Vec::new();
    while let Some(entry) = dir.read() {
        let entry = entry.map_err(Refused::Errno)?;
        entries.push(Entry {
            name: entry.file_name().to_bytes().to_vec(),
            kind: Kind::from_file_type(entry.file_type()),
            inode: entry.ino(),
            offset: entry.offset(),
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Coarse;
    use std::cell::Cell;

    /// The coarse clock reads the folder's ctime until its entries have been read, then has
    /// passed it. A name added in the ctime's own tick during the read could leave the folder's
    /// stamp as it was, so only a clock that had passed the ctime before the read proves it.
    #[test]
    fn a_folder_whose_ctime_settles_only_during_the_listing_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = Root::pin(&dir.path().canonicalize().unwrap()).unwrap();
        let changed = root.stat(Path::new("")).unwrap().changed();
        let read = Cell::new(false);
        let after_the_read = || read.set(true);
        let clock = || Coarse::from_nanos(if read.get() { i64::MAX } else { changed });
        let probe = Probe {
            between: &after_the_read,
            coarse: &clock,
        };
        assert_eq!(
            listed(&root, Path::new(""), &probe),
            Err(Refused::Unsettled)
        );
        let passed = || Coarse::from_nanos(i64::MAX);
        let settled = Probe {
            between: &|| {},
            coarse: &passed,
        };
        assert!(listed(&root, Path::new(""), &settled).is_ok());
    }

    fn listing(entries: Vec<Entry>) -> Listing {
        let here = std::fs::File::open(".").unwrap();
        let stamp = Stamp::of(&here).unwrap();
        Listing { stamp, entries }
    }

    #[test]
    fn the_portable_listing_ignores_order_inodes_and_offsets_and_the_raw_one_keeps_them() {
        let one = listing(vec![
            Entry::new(".", Kind::Directory, 1, 1),
            Entry::new("b", Kind::File, 7, 2),
            Entry::new("a", Kind::Directory, 8, 3),
        ]);
        let other = listing(vec![
            Entry::new("a", Kind::Directory, 18, 9),
            Entry::new("b", Kind::File, 17, 4),
            Entry::new(".", Kind::Directory, 11, 2),
        ]);
        assert_eq!(one.portable(), other.portable());
        assert_eq!(
            one.portable(),
            [
                (&b"a"[..], Some(Kind::Directory)),
                (&b"b"[..], Some(Kind::File))
            ]
        );
        assert_ne!(one.raw(), other.raw());
        let reordered = listing(one.raw().iter().rev().cloned().collect());
        assert_ne!(
            one.raw(),
            reordered.raw(),
            "order alone changes the raw listing"
        );
        assert_eq!(one.portable(), reordered.portable());
    }

    #[test]
    fn a_kind_change_changes_the_portable_listing() {
        let file = listing(vec![Entry::new("a", Kind::File, 1, 1)]);
        let folder = listing(vec![Entry::new("a", Kind::Directory, 1, 1)]);
        assert_ne!(file.portable(), folder.portable());
    }
}
