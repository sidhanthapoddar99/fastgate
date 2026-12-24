//! The folders in fastgate's home that each hold builds, and the one rule by which they go: at once
//! when the checkout they are for is gone, else when nobody used them for a long time. A folder that
//! goes too early costs a cold build and can break a running one, and one that stays costs only
//! space until the next look, so whatever is not sure stays.
//!
//! Such a folder holds, beside its builds:
//! - `lock`: held by whoever uses the folder. Its time is the last use.
//! - `checkout`: the path of the checkout, the file system it was on, and the machine or container
//!   that saw it there. A drive that is not mounted now is another file system, and a path in a
//!   container says nothing outside of it, so neither is taken for gone.
//!
//! A folder that goes is first renamed to `.removed-<name>-<time>`, at once and under its lock. So
//! nobody finds half of one, and the next cleanup finishes what a killed one left.

mod look;
pub mod opened;
mod place;

pub use look::{DAY_MS, How, Look, Notes};

use super::{atomic, erase, file, flock};
use place::Place;
use serde::Serialize;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const LOCK: &str = "lock";
const CHECKOUT: &str = "checkout";
const REMOVED: &str = ".removed-";
/// How long a folder stays after its last use, unless a [`Look`] says otherwise.
pub const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How often a cleanup may take a folder from the one who makes it.
const TRIES: u32 = 100;

/// One folder, as a person who looks at the disk needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Info {
    pub id: String,
    /// The checkout it is for, or nothing when that is not known.
    pub checkout: String,
    /// What it holds, or after a removal what that freed.
    pub bytes: u64,
    pub last_used_unix_ms: Option<u64>,
    /// Whether a run has it.
    pub busy: bool,
}

/// What a cleanup removed, or would remove.
#[derive(Debug, Default)]
pub struct Pruned {
    /// Those that went whole.
    pub folders: Vec<Info>,
    /// The bytes that went of folders of which a part is left.
    pub of_parts: u64,
    /// Whether a folder that had to go stayed because a run has it.
    pub busy: bool,
    /// Whether the time was over before everything was deleted.
    pub unfinished: bool,
    /// What could not be removed, and why.
    pub failed: Vec<String>,
}

impl Pruned {
    /// Counts what `other` did too.
    pub fn add(&mut self, other: Self) {
        self.folders.extend(other.folders);
        self.of_parts += other.of_parts;
        self.busy |= other.busy;
        self.unfinished |= other.unfinished;
        self.failed.extend(other.failed);
    }
}

/// When folders of one kind were last used, and how to hold one against whoever uses it.
pub struct Rule<'a> {
    pub used: &'a dyn Fn(&Path) -> Option<SystemTime>,
    /// `None` when somebody has the folder.
    pub hold: &'a dyn Fn(&Path) -> Option<Vec<flock::FileLock>>,
    /// Whether each goes that nobody has, however new it is.
    pub all: bool,
}

impl Rule<'static> {
    /// The rule of a folder with a lock of its own.
    pub const OWNED: Self = Self {
        used: &used,
        hold: &alone,
        all: false,
    };
}

impl Rule<'_> {
    /// Whether the folder at `dir` has to go.
    fn takes(&self, dir: &Path, look: &mut Look) -> bool {
        is_left(dir)
            || self.all
            || place(dir).is_some_and(|place| place.is_gone())
            || look.is_old(dir, self.used)
    }
}

/// Holds the folder at `dir` for the checkout at `root`, beside others that use it, until the lock
/// is dropped. The folder is made when it is missing.
pub fn share(dir: &Path, root: &Path) -> io::Result<flock::FileLock> {
    for _ in 0..TRIES {
        match atomic::private_dir_builder().create(dir) {
            Err(why) if why.kind() != io::ErrorKind::AlreadyExists => return Err(why),
            _ => {}
        }
        let lock = match flock::open_lock_file(&dir.join(LOCK)) {
            // A cleanup took the folder since.
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            lock => lock?,
        };
        lock.lock_shared()?;
        let lock = flock::FileLock::from_locked(lock);
        if is_at(dir, lock.file()) {
            used_by(lock.file(), dir, root)?;
            return Ok(lock);
        }
    }
    Err(io::Error::other("it goes each time it is made"))
}

/// The lock of the folder at `dir` for one user alone, or `None` when somebody has the folder or it
/// was removed meanwhile.
pub fn locked(dir: &Path) -> io::Result<Option<File>> {
    let lock = match flock::open_lock_file(&dir.join(LOCK)) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(None),
        lock => lock?,
    };
    match lock.try_lock() {
        Ok(()) => Ok(is_at(dir, &lock).then_some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(why)) => Err(why),
    }
}

/// Whether `lock` is still the lock of the folder at `dir`.
fn is_at(dir: &Path, lock: &File) -> bool {
    let same = || Some(file::id_from_file(lock).ok()? == file::id_at(&dir.join(LOCK)).ok()?);
    same().unwrap_or(false)
}

/// Notes that the checkout at `root` uses the folder at `dir` now. The caller holds its `lock`.
pub fn used_by(lock: &File, dir: &Path, root: &Path) -> io::Result<()> {
    lock.set_modified(SystemTime::now())?;
    // Without a path that can be told, only the folder's age counts.
    let Some(place) = Place::of(root) else {
        return Ok(());
    };
    let note = place.note();
    let path = dir.join(CHECKOUT);
    if fs::read_to_string(&path).is_ok_and(|known| known == note) {
        return Ok(());
    }
    let written = atomic::write_unflushed(&path, note.as_bytes());
    written.map_err(|why| io::Error::other(why.cause))
}

/// Where the checkout is that the folder at `dir` is for.
fn place(dir: &Path) -> Option<Place> {
    Place::parse(&fs::read_to_string(dir.join(CHECKOUT)).ok()?)
}

/// When somebody last used the folder at `dir`. One without a lock is being made, or was not to the
/// end.
fn used(dir: &Path) -> Option<SystemTime> {
    let lock = dir.join(LOCK).metadata().or_else(|_| dir.metadata());
    lock.ok()?.modified().ok()
}

fn alone(dir: &Path) -> Option<Vec<flock::FileLock>> {
    Some(vec![flock::FileLock::from_locked(locked(dir).ok()??)])
}

/// Whether `name` is a key of `digits` digits, as fastgate names what it makes from a hash.
pub fn is_key(name: &str, digits: usize) -> bool {
    name.len() == digits && name.bytes().all(|ch| ch.is_ascii_hexdigit())
}

/// Whether the folder at `dir` is what a cleanup that did not end left.
pub fn is_left(dir: &Path) -> bool {
    let name = dir.file_name().unwrap_or_default();
    name.as_encoded_bytes().starts_with(REMOVED.as_bytes())
}

/// Removes those of `folders` that `rule` takes, and finishes the removal of one that is left. It
/// goes on after a failure.
pub fn clean(folders: Vec<PathBuf>, rule: &Rule<'_>, look: &mut Look) -> Pruned {
    let (mut pruned, mut aside) = (Pruned::default(), Vec::new());
    for dir in folders {
        if look.how.is_over() {
            pruned.unfinished = true;
            break;
        }
        if !rule.takes(&dir, look) {
            continue;
        }
        let mut info = info(&dir);
        if is_left(&dir) && !matches!(look.how, How::Preview) {
            aside.push((dir, info));
            continue;
        }
        let held = match is_left(&dir) {
            true => Some(Vec::new()),
            false => (rule.hold)(&dir),
        };
        let Some(held) = held else {
            pruned.busy = true;
            continue;
        };
        // Windows renames no folder in which a file is open. So there the locks go first, and
        // whoever takes the folder now stops the rename.
        let held = (!cfg!(windows)).then_some(held);
        // Somebody may have used it and ended since the first look.
        if !rule.takes(&dir, look) {
            continue;
        }
        if matches!(look.how, How::Preview) {
            info.bytes = bytes(&dir);
            pruned.folders.push(info);
            continue;
        }
        let moved = set_aside(&dir);
        drop(held);
        match moved {
            Ok(dir) => aside.push((dir, info)),
            Err(why) => pruned.failed.push(format!("{}: {why}", dir.display())),
        }
    }
    for (dir, mut info) in aside {
        match erase::counted(&dir, look.how.until(), &mut info.bytes) {
            Ok(true) => {
                pruned.folders.push(info);
                continue;
            }
            Ok(false) => pruned.unfinished = true,
            Err(why) => {
                let why = format!("{} could not be removed: {why}", dir.display());
                pruned.failed.push(why);
            }
        }
        pruned.of_parts += info.bytes;
    }
    (pruned.folders).sort_by_key(|folder| folder.last_used_unix_ms);
    pruned
}

/// Gives the folder at `dir` a name under which nobody but a cleanup finds it.
fn set_aside(dir: &Path) -> io::Result<PathBuf> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let now = crate::time::now_ms();
    let aside = dir.with_file_name(format!("{REMOVED}{name}-{now}"));
    fs::rename(dir, &aside).map(|()| aside)
}

/// The folders right in `all`.
pub fn folders(all: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(all).into_iter().flatten().flatten();
    let folders = entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
    folders.map(|entry| entry.path()).collect()
}

/// Each of `folders` with its size, the one used longest ago first.
pub fn list(folders: Vec<PathBuf>) -> Vec<Info> {
    let sized = |dir: PathBuf| Info {
        bytes: bytes(&dir),
        busy: is_busy(&dir),
        ..info(&dir)
    };
    let mut all: Vec<Info> = folders.into_iter().map(sized).collect();
    all.sort_by_key(|folder| folder.last_used_unix_ms);
    all
}

/// Whether somebody has the folder at `dir`.
fn is_busy(dir: &Path) -> bool {
    let lock = dir.join(LOCK);
    lock.exists() && flock::held(&lock) != Some(false)
}

/// The folder at `dir` without its size, and as if nobody had it.
fn info(dir: &Path) -> Info {
    let root = place(dir).map(|place| place.root.display().to_string());
    Info {
        id: dir.file_name().unwrap_or_default().to_string_lossy().into(),
        checkout: root.unwrap_or_default(),
        bytes: 0,
        last_used_unix_ms: used(dir).and_then(crate::time::unix_ms),
        busy: false,
    }
}

/// The bytes of the files at `path`. A file that goes meanwhile is no fault of this look.
pub fn bytes(path: &Path) -> u64 {
    let size = |entry: fs::DirEntry| match entry.metadata() {
        Ok(meta) if meta.is_dir() => bytes(&entry.path()),
        meta => meta.map_or(0, |meta| meta.len()),
    };
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {
            let entries = fs::read_dir(path).into_iter().flatten().flatten();
            entries.map(size).sum()
        }
        meta => meta.map_or(0, |meta| meta.len()),
    }
}

#[cfg(test)]
mod tests;
