//! One observation of a checkout: what Git ignored at that moment, and what every ignored walk of
//! that moment read from disk. The views of a moment (its look, the look widened to a target's
//! whole reach, and the full checkout) share one, so each folder is enumerated and each package
//! record is read once however many targets, filters and views ask. A later look starts a new
//! observation, so a confirmation reads everything again.
//!
//! Only complete answers are kept. A read that failed, ran out of time or was too large is not
//! kept, and the caller reads on its own, as it would without an observation, so every refusal
//! and deadline stays the caller's own.

mod cells;
mod entries;

use super::packages::read_dir;
use super::walk::runs;
use crate::Unkeyable;
use crate::files::Files;
use crate::files::stamp::Stamp;
use cells::Cells;
pub use entries::Entries;
pub(super) use entries::Entry;
use fastgate_base::fs::file::is_absent;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use std::{fs, io};

/// No folder with more entries than this is kept: the walk refuses one as large anyway, and a
/// Cargo profile scan that streams one keeps no entry of it.
const MOST_IN_A_FOLDER: usize = super::walk::MOST_BUFFERED;
/// The largest package record that is kept. A larger one is read by each caller.
const LARGEST_RECORD: usize = 1 << 20;

/// What a moment's ignored walks share.
#[derive(Default)]
pub struct Observation {
    entries: OnceLock<Result<Arc<Entries>, Unkeyable>>,
    folders: Cells<Folder>,
    records: Cells<Record>,
    /// Where each link leads, or nothing there.
    reals: Cells<Option<PathBuf>>,
}

/// A package record as one read found it: its bytes and the stamp of the file it leads to, or
/// nothing there.
pub(super) type Record = Option<(Arc<[u8]>, Stamp)>;

/// A folder as one enumeration found it.
#[derive(Clone)]
pub(super) enum Folder {
    Absent,
    Listed(Arc<[Found]>),
    /// Too many entries to keep. Each caller streams it on its own.
    TooLarge,
}

/// One entry of a folder, with its metadata read the first time a walk asks for it.
pub(super) struct Found {
    pub(super) name: String,
    pub(super) kind: EntryKind,
    meta: OnceLock<Option<Meta>>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum EntryKind {
    Folder,
    File,
    Link,
    Other,
}

/// What a walk takes from an entry's own metadata, which does not follow a link.
#[derive(Clone, Copy)]
pub(super) struct Meta {
    pub(super) size: u64,
    /// Whether it is a program or a library that a program loads.
    pub(super) runs: bool,
}

impl EntryKind {
    pub(super) fn of(kind: fs::FileType) -> Self {
        if kind.is_symlink() {
            Self::Link
        } else if kind.is_dir() {
            Self::Folder
        } else if kind.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }
}

impl Meta {
    pub(super) fn of(name: &str, meta: &fs::Metadata) -> Self {
        Self {
            size: meta.len(),
            runs: runs(name, meta),
        }
    }
}

impl Found {
    /// The entry's metadata, read once for the observation. `None` when it cannot be read.
    pub(super) fn meta(&self, folder: &Path) -> Option<Meta> {
        *self.meta.get_or_init(|| {
            let meta = fs::symlink_metadata(folder.join(&self.name)).ok()?;
            Some(Meta::of(&self.name, &meta))
        })
    }
}

impl Observation {
    /// What Git ignores at this moment, asked once for every view of it.
    pub fn entries(&self, files: &Files, until: Instant) -> Result<Arc<Entries>, Unkeyable> {
        let entries = self
            .entries
            .get_or_init(|| files.ignored_entries(until).map(Arc::new));
        entries.clone()
    }

    /// The folder at `full`, enumerated once for the observation. `None` when this enumeration
    /// could not finish by `until` or failed, so the caller reads it on its own.
    pub(super) fn folder(&self, full: &Path, until: Instant) -> Option<Folder> {
        let cost = |folder: &Folder| match folder {
            Folder::Listed(entries) => entries.iter().map(|entry| entry.name.len() + 64).sum(),
            Folder::Absent | Folder::TooLarge => 64,
        };
        self.folders.get(full, || enumerate(full, until), cost).ok()
    }

    /// The package record at `full`, read once for the observation by `read`. An error is not
    /// kept, so each caller meets its own.
    pub(super) fn record<E>(
        &self,
        full: &Path,
        read: impl FnOnce() -> Result<Record, E>,
    ) -> Result<Record, E> {
        let cost = |record: &Record| match record {
            Some((bytes, _)) if bytes.len() > LARGEST_RECORD => usize::MAX,
            Some((bytes, _)) => bytes.len() + 128,
            None => 128,
        };
        self.records.get(full, read, cost)
    }
}

impl Observation {
    /// Where the path `full` leads with every link followed, once for the observation, or `None`
    /// when nothing is there.
    pub(super) fn real(&self, full: &Path) -> io::Result<Option<PathBuf>> {
        let cost =
            |real: &Option<PathBuf>| real.as_ref().map_or(64, |real| real.as_os_str().len() + 64);
        self.reals.get(full, || real(full), cost)
    }
}

/// Where the path `full` leads now with every link followed, or `None` when nothing is there.
pub(super) fn real(full: &Path) -> io::Result<Option<PathBuf>> {
    match fastgate_base::path::canonical(full) {
        Ok(real) => Ok(Some(real)),
        Err(why) if is_absent(&why) => Ok(None),
        Err(why) => Err(why),
    }
}

/// The entries of the folder at `full` in the order the system gives them. A name that is not
/// UTF-8, or an entry that cannot be read, leaves the caller to refuse the folder itself.
fn enumerate(full: &Path, until: Instant) -> Result<Folder, ()> {
    let listed = match read_dir(full) {
        Ok(listed) => listed,
        Err(why) if is_absent(&why) => return Ok(Folder::Absent),
        Err(_) => return Err(()),
    };
    let mut entries = Vec::new();
    for entry in listed {
        if Instant::now() >= until {
            return Err(());
        }
        if entries.len() >= MOST_IN_A_FOLDER {
            return Ok(Folder::TooLarge);
        }
        let entry = entry.map_err(drop)?;
        entries.push(Found {
            name: entry.file_name().into_string().map_err(drop)?,
            kind: EntryKind::of(entry.file_type().map_err(drop)?),
            meta: OnceLock::new(),
        });
    }
    Ok(Folder::Listed(entries.into()))
}
