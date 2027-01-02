//! Where the run's table lies, and how one process after another changes it.
//!
//! The folder in the run's own folder on the disk is where every process of the run starts. It holds
//! the lock, and the place of the table when that is in memory. Each case changes the table twice,
//! and a disk that is behind holds up every one of those writes, so the table lies in the memory-backed
//! folder of the process that made it, when it has one.
//!
//! A table on the disk always counts, and whoever holds the lock looks for it first. A run without
//! memory for its table so has it there from the start, and one whose memory fills up moves it there
//! with its next change. Every process sees the move, and the table left in memory is never read again.

use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::sync::lock;
use fastgate_schedule::run_table::Table;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const FOLDER: &str = ".rust-build-turn";
pub(super) const TABLE: &str = "table.json";
/// The lock is a file of its own and never replaced, so all who take it take the same one.
const LOCK: &str = "lock";
/// Where the table lies in memory, written once by the process that made it.
const PLACE: &str = "place.json";
/// A table takes less than a hundred bytes for each worker.
pub(super) const MOST_BYTES: usize = 1 << 20;
/// A change takes well under a millisecond, and the kernel frees the lock of a process that dies.
/// So a lock that stays held has a holder that waits itself, mostly for a disk that is behind: a
/// removed container makes the kernel write out everything first, which can take many seconds. Only
/// a holder that never goes on ends this wait, and with it the run.
const LOCKED_FOR: Duration = Duration::from_secs(5 * 60);

/// The folders a run's table can lie in.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    /// The run's own folder, the same for every process of the run.
    pub run: &'a Folder,
    /// A private memory-backed folder of this process, which lasts as long as the run's work when
    /// this process is the one that makes the table.
    pub memory: Option<&'a Path>,
}

/// The place of the folder in memory, with the identity it had when it was made.
#[derive(Debug, Serialize, Deserialize)]
struct Memory {
    path: PathBuf,
    identity: (u64, u64),
}

/// A shared table lives in a file. When only one process ever touches
/// the table, the same mutex can hold it directly.
type Inside = Arc<Mutex<Option<Box<Table>>>>;

#[derive(Debug)]
pub(super) struct Store {
    /// The folder on the disk.
    pub(super) folder: Folder,
    memory: Option<Folder>,
    /// This process's own line for the lock.
    inside: Inside,
}

impl Store {
    pub(super) fn local(folder: Folder, table: Table) -> Self {
        Self {
            folder,
            memory: None,
            inside: Arc::new(Mutex::new(Some(Box::new(table)))),
        }
    }

    /// The store of the run at `place`, and whether this call made it, so that its table is still to
    /// be written.
    pub(super) fn open(place: Place<'_>) -> Result<(Self, bool), String> {
        let made = place.run.claim_child(FOLDER);
        let new = made.is_ok();
        let folder = made.or_else(|_| Folder::open_private(&place.run.path().join(FOLDER)))?;
        let memory = match new {
            // Without memory the table lies on the disk, which is slower and just as right.
            true => place.memory.and_then(|of| claim(&folder, of).ok()),
            false => find(&folder)?,
        };
        let inside = inside(folder.path());
        let store = Self {
            folder,
            memory,
            inside,
        };
        Ok((store, new))
    }

    /// Takes the table for one change or one look. The threads of this process queue among themselves
    /// first, so only one of them at a time waits for the file, which is what holds between processes.
    pub(super) fn lock(&self) -> Result<Locked<'_>, String> {
        let end = Instant::now() + LOCKED_FOR;
        let inside = lock(&self.inside);
        if inside.is_some() {
            return Ok(Locked {
                store: self,
                memory: Cell::new(None),
                _file: None,
                inside,
            });
        }
        let path = self.folder.path().join(LOCK);
        let fault = |why: io::Error| format!("{}: {why}", path.display());
        let file = open_lock_file(&path).map_err(fault)?;
        let file = FileLock::exclusive_until(file, end, || Ok(()), fault)?;
        let memory = match on_disk(&self.folder)? {
            true => None,
            false => self.memory.as_ref(),
        };
        Ok(Locked {
            store: self,
            memory: Cell::new(memory),
            _file: Some(file),
            inside,
        })
    }
}

/// The table while this thread alone may read and change it.
pub(super) struct Locked<'s> {
    store: &'s Store,
    /// The folder in memory, while the table is there.
    memory: Cell<Option<&'s Folder>>,
    // Fields drop in this order: the file is free before the next thread of this process asks.
    _file: Option<FileLock>,
    pub(super) inside: MutexGuard<'s, Option<Box<Table>>>,
}

impl Locked<'_> {
    pub(super) fn read(&self) -> Result<Option<Vec<u8>>, String> {
        let folder = self.memory.get().unwrap_or(&self.store.folder);
        folder.read_bounded(TABLE, MOST_BYTES)
    }

    /// Replaces the table. One that memory has no room for goes to the disk and stays there.
    pub(super) fn write(&self, bytes: &[u8]) -> Result<(), String> {
        if let Some(memory) = self.memory.get()
            && memory.replace(TABLE, bytes).is_ok()
        {
            return Ok(());
        }
        self.store.folder.replace(TABLE, bytes)?;
        self.memory.set(None);
        Ok(())
    }
}

/// Makes the table's folder in `memory` and tells the run's other processes where it is.
fn claim(folder: &Folder, memory: &Path) -> Result<Folder, String> {
    let made = Folder::claim(&memory.join(FOLDER))?;
    let place = Memory {
        path: made.path().to_owned(),
        identity: made.identity(),
    };
    let place = serde_json::to_vec(&place).map_err(|why| why.to_string())?;
    folder.write_once(PLACE, &place)?;
    Ok(made)
}

/// The table's folder in memory, as the process that made it told. One that is gone is an error,
/// unless the table moved to the disk.
fn find(folder: &Folder) -> Result<Option<Folder>, String> {
    let Some(place) = folder.read_bounded(PLACE, MOST_BYTES)? else {
        return Ok(None);
    };
    let place: Memory = serde_json::from_slice(&place)
        .map_err(|why| format!("the place of the run's memory table cannot be read: {why}"))?;
    match Folder::reopen_claim(&place.path, place.identity) {
        Ok(memory) => Ok(Some(memory)),
        Err(_) if on_disk(folder)? => Ok(None),
        Err(why) => Err(format!("the run's memory table is missing: {why}")),
    }
}

fn on_disk(folder: &Folder) -> Result<bool, String> {
    let path = folder.path().join(TABLE);
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(why) => Err(format!("{}: {why}", path.display())),
    }
}

/// The one mutex of this process for the table of `folder`, whichever view of it asks.
fn inside(folder: &Path) -> Inside {
    static INSIDE: Mutex<BTreeMap<PathBuf, Inside>> = Mutex::new(BTreeMap::new());
    lock(&INSIDE).entry(folder.to_owned()).or_default().clone()
}

#[cfg(test)]
mod tests;
