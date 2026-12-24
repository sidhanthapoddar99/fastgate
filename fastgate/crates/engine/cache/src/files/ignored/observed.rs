//! One observation of a checkout: what Git ignored at that moment, and what every ignored walk of
//! that moment read from disk. The views of a moment (its look, the look widened to a target's
//! whole reach, and the full checkout) share one, so each folder is enumerated and each package
//! record is read once however many targets, filters and views ask. A later look starts a new
//! observation, so a confirmation reads everything again. Only a first look that starts from the
//! listing of the look before it, while nothing ran, shares that look's observation.
//!
//! Only complete answers are kept, within one budget for the whole observation. A read that
//! failed, ran out of time, was too large or did not fit is not kept, and the caller reads on its
//! own, as it would without an observation, so every refusal and deadline stays the caller's own.
//! A folder past the buffer is enumerated up to that point once, then by each caller in full.

mod cells;
mod entries;

use super::walk::runs;
use crate::Unkeyable;
use crate::files::Files;
use crate::files::git::Answer;
use crate::files::seen::Look;
use crate::files::stamp::Stamp;
use cells::{Budget, Cells};
pub use entries::Entries;
pub(super) use entries::Entry;
use fastgate_base::fs::file::{is_absent, stamped_now};
use fastgate_workspace::git::{LsFiles, Repo};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Instant;
use std::{fs, io};

/// No folder with more entries than this is kept: the walk refuses one as large anyway, and a
/// Cargo profile scan that streams one keeps no entry of it.
const MOST_IN_A_FOLDER: usize = super::walk::MOST_BUFFERED;
/// The largest package record that is kept. A larger one is read by each caller.
const LARGEST_RECORD: usize = 1 << 20;

/// How many bytes one observation keeps in all. Past it, each read is the caller's alone.
const MOST_KEPT: usize = 128 << 20;

/// The last observation made beside each listing that this process still keeps.
static BESIDE: Mutex<Vec<(Weak<LsFiles>, Arc<Observation>)>> = Mutex::new(Vec::new());

/// The start of a look at a checkout, for the look's [`Observation`].
pub(crate) struct Began {
    at: (i64, i64),
    /// Whether a later look confirms this one, so it may start from the listing before it.
    first: bool,
    ignored: Option<Answer>,
}

impl Began {
    /// Notes the time, and asks Git what it ignores in `repo`'s checkout while the look lists it.
    /// A `first` look that finds an earlier look's observation takes the answer from there.
    pub(crate) fn now(repo: &Repo, first: bool) -> Self {
        let at = stamped_now();
        let known = first && Observation::before(repo).is_some();
        Self {
            at,
            first,
            ignored: (!known).then(|| Answer::ignored(repo)),
        }
    }
}

/// What a moment's ignored walks share.
pub struct Observation {
    /// Which observation of this process it is, for the trace of the walks that share it.
    id: u64,
    /// When the look began that listed the files, on the clock that a change time is told by.
    pub(crate) began: (i64, i64),
    /// What Git ignores, asked for as the look began, until somebody takes the answer.
    asked: Mutex<Option<Answer>>,
    entries: OnceLock<Result<Arc<Entries>, Unkeyable>>,
    budget: Budget,
    folders: Cells<Folder>,
    records: Cells<Record>,
    /// Where each link leads, or nothing there.
    reals: Cells<Option<PathBuf>>,
}

impl Default for Observation {
    fn default() -> Self {
        Self::within(MOST_KEPT)
    }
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
    meta: OnceLock<Meta>,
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
    /// The entry's metadata, read once for the observation. `None` when it cannot be read now,
    /// which is not kept, so the next caller looks again.
    pub(super) fn meta(&self, folder: &Path) -> Option<Meta> {
        if let Some(meta) = self.meta.get() {
            return Some(*meta);
        }
        let meta = fs::symlink_metadata(folder.join(&self.name)).ok()?;
        Some(*self.meta.get_or_init(|| Meta::of(&self.name, &meta)))
    }
}

impl Observation {
    /// An observation that keeps at most `most` bytes.
    fn within(most: usize) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            began: Default::default(),
            asked: Mutex::default(),
            entries: OnceLock::new(),
            budget: Budget::new(most),
            folders: Cells::default(),
            records: Cells::default(),
            reals: Cells::default(),
        }
    }

    /// The observation of a look at `repo`'s checkout. A `first` look that starts from the listing
    /// of the look before it takes that look's observation too: both were read while nothing ran,
    /// and the later look that confirms every answer of this one observes the checkout anew. Any
    /// other look, which `began` then, gets a new one.
    pub(crate) fn of_look(repo: &Repo, began: Began) -> Arc<Self> {
        if began.first
            && let Some(observed) = Self::before(repo)
        {
            return observed;
        }
        let observed = Arc::new(Self {
            began: began.at,
            asked: Mutex::new(began.ignored),
            ..Self::default()
        });
        if let Some(listed) = repo.kept_listing() {
            let mut beside = BESIDE.lock().unwrap_or_else(PoisonError::into_inner);
            beside.retain(|(of, _)| of.strong_count() > 0 && of.as_ptr() != Arc::as_ptr(&listed));
            beside.push((Arc::downgrade(&listed), Arc::clone(&observed)));
        }
        observed
    }

    /// The observation beside the listing of `repo`'s checkout that this process keeps now. One
    /// whose answer came too late is none, so Git is asked again.
    fn before(repo: &Repo) -> Option<Arc<Self>> {
        let listed = repo.kept_listing()?;
        let beside = BESIDE.lock().unwrap_or_else(PoisonError::into_inner);
        let own = |(of, _): &&(Weak<LsFiles>, _)| of.as_ptr() == Arc::as_ptr(&listed);
        let (_, observed) = beside.iter().find(own)?;
        (!matches!(observed.entries.get(), Some(Err(_)))).then(|| Arc::clone(observed))
    }

    /// Which observation of this process it is.
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    /// What Git ignores at this moment, asked once for every view of it.
    pub fn entries(&self, files: &Files, until: Instant) -> Result<Arc<Entries>, Unkeyable> {
        let entries = self.entries.get_or_init(|| {
            let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
            files
                .ignored_entries_asked(asked.take(), until)
                .map(Arc::new)
        });
        entries.clone()
    }

    /// The folder at `full`, enumerated once for the observation. `None` when this enumeration
    /// could not finish by `until` or failed, so the caller reads it on its own.
    pub(super) fn folder(&self, full: &Path, until: Instant) -> Option<Folder> {
        let cost = |folder: &Folder| match folder {
            Folder::Listed(entries) => entries.iter().map(|entry| entry.name.len() + 64).sum(),
            Folder::Absent | Folder::TooLarge => 0,
        };
        let budget = &self.budget;
        self.folders
            .get(budget, full, || enumerate(full, until), cost)
            .ok()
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
            Some((bytes, _)) => bytes.len(),
            None => 0,
        };
        self.records.get(&self.budget, full, read, cost)
    }

    /// Where the path `full` leads with every link followed, once for the observation, or `None`
    /// when nothing is there.
    fn real(&self, full: &Path) -> io::Result<Option<PathBuf>> {
        let cost = |real: &Option<PathBuf>| real.as_ref().map_or(0, |real| real.as_os_str().len());
        self.reals.get(&self.budget, full, || real(full), cost)
    }
}

/// Where the path `path`, relative to the look's checkout, leads with every link followed, or
/// `None` when nothing is there. The look's observation answers once for every walk.
pub(super) fn resolved(look: &Look, path: &str) -> io::Result<Option<PathBuf>> {
    let full = look.root.join(path);
    match &look.observed {
        Some(seen) => seen.real(&full),
        None => real(&full),
    }
}

/// Enumerates the folder at `full` on disk, counted for the run's report.
pub(super) fn read_dir(full: &Path) -> io::Result<fs::ReadDir> {
    fastgate_base::trace::record_ignored_folder_read();
    #[cfg(test)]
    crate::files::tests::read_on_disk(crate::files::tests::OnDisk::Folder, full);
    fs::read_dir(full)
}

/// Where the path `full` leads now with every link followed, or `None` when nothing is there.
fn real(full: &Path) -> io::Result<Option<PathBuf>> {
    match fastgate_base::path::canonical(full) {
        Ok(real) => Ok(Some(real)),
        Err(why) if is_absent(&why) => Ok(None),
        Err(why) => Err(why),
    }
}

/// The entries of the folder at `full` in the order the system gives them. A name that is not
/// UTF-8, or an entry that cannot be read, leaves the caller to refuse the folder itself.
fn enumerate(full: &Path, until: Instant) -> Result<Folder, ()> {
    if Instant::now() >= until {
        return Err(());
    }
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
    #[cfg(test)]
    crate::files::tests::listed_folder(full);
    Ok(Folder::Listed(entries.into()))
}

#[cfg(test)]
mod tests;
