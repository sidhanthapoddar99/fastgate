//! A directory's listing: every name and type, sorted, for the portable projection, and the order
//! the directory returned them in, with inode numbers and offsets, for the raw one.

use super::Kind;
use crate::frame::hasher;
use crate::{Digest, Error, Name, Result};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Listing {
    sorted: Vec<(Name, Kind)>,
    native: Option<Vec<RawEntry>>,
}

/// One entry as the directory returned it. `.` and `..` are left out by the reader.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RawEntry {
    pub name: Name,
    pub kind: Kind,
    pub ino: u64,
    pub offset: i64,
}

impl Listing {
    /// A listing with no native order, which only the portable projection can hash.
    pub fn new(entries: Vec<(Name, Kind)>) -> Result<Self> {
        Ok(Self {
            sorted: sorted(entries)?,
            native: None,
        })
    }

    /// A listing in the order the directory returned it.
    pub fn native(entries: Vec<RawEntry>) -> Result<Self> {
        let pairs = entries.iter().map(|e| (e.name.clone(), e.kind)).collect();
        Ok(Self {
            sorted: sorted(pairs)?,
            native: Some(entries),
        })
    }

    pub fn entries(&self) -> &[(Name, Kind)] {
        &self.sorted
    }

    pub(crate) fn has_native(&self) -> bool {
        self.native.is_some()
    }

    /// The names digest: sorted names and types, or under the raw projection every entry in its
    /// native order with its inode number and offset.
    pub(crate) fn digest(&self, raw: bool) -> Digest {
        match (&self.native, raw) {
            (Some(native), true) => {
                let mut hash = hasher(b"raw-names");
                hash.count(native.len());
                for entry in native {
                    hash.field(entry.name.as_bytes()).u8(entry.kind.code());
                    hash.u64(entry.ino).u64(entry.offset as u64);
                }
                hash.finish()
            }
            _ => {
                let mut hash = hasher(b"names");
                hash.count(self.sorted.len());
                for (name, kind) in &self.sorted {
                    hash.field(name.as_bytes()).u8(kind.code());
                }
                hash.finish()
            }
        }
    }
}

fn sorted(mut entries: Vec<(Name, Kind)>) -> Result<Vec<(Name, Kind)>> {
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if entries.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(Error::Duplicate("listed names"));
    }
    Ok(entries)
}
