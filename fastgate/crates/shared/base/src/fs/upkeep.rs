//! The folders in fastgate's home that each hold builds, and the one rule by which they go: at once
//! when the checkout they are for is gone, else when nobody used them for a long time.
//!
//! Such a folder holds, beside its builds:
//! - `lock`: held by whoever uses the folder. Its time is the last use.
//! - `checkout`: the path of the checkout, and the file system it was on. A drive that is not
//!   mounted now is another file system, so its checkouts are not taken for gone.
//!
//! A folder that goes is first renamed to `.removed-<name>-<time>`, at once and under its lock. So
//! nobody finds half of one, and the next cleanup finishes what a killed one left.

use super::{atomic, erase, file, flock};
use serde::Serialize;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const LOCK: &str = "lock";
const CHECKOUT: &str = "checkout";
const REMOVED: &str = ".removed-";
/// How long a folder stays after its last use.
pub const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How often a cleanup may take a folder from the one who makes it.
const TRIES: u32 = 100;
/// How many levels of folders a removal takes apart, so that it can stop in time: down to the
/// versions of one crate in Cargo's folder, below the folder of its checkout and its system.
const PIECES: u32 = 6;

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
    pub folders: Vec<Info>,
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
        self.busy |= other.busy;
        self.unfinished |= other.unfinished;
        self.failed.extend(other.failed);
    }
}

/// Which folders go, and how to hold one against whoever uses it.
pub struct Rule<'a> {
    pub goes: &'a dyn Fn(&Path) -> bool,
    /// `None` when somebody has the folder.
    pub hold: &'a dyn Fn(&Path) -> Option<Vec<flock::FileLock>>,
}

impl Rule<'static> {
    /// The rule of a folder with a lock of its own.
    pub const OWNED: Self = Self {
        goes: &over,
        hold: &alone,
    };
}

/// How far a cleanup goes.
#[derive(Debug, Clone, Copy)]
pub enum How {
    /// It only says what would go.
    Preview,
    Whole,
    /// It stops at this moment, and the next one does the rest.
    Until(Instant),
}

impl How {
    pub fn until(self) -> Option<Instant> {
        match self {
            Self::Until(until) => Some(until),
            _ => None,
        }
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
    // Without a file system or a path that can be told, only the folder's age counts.
    let Some((disk, root)) = disk(root).zip(root.to_str()) else {
        return Ok(());
    };
    let note = format!("{disk}\n{root}");
    let path = dir.join(CHECKOUT);
    if fs::read_to_string(&path).is_ok_and(|known| known == note) {
        return Ok(());
    }
    let written = atomic::write_unflushed(&path, note.as_bytes());
    written.map_err(|why| io::Error::other(why.cause))
}

/// What tells the file system that holds `path` from any other one. It is the same after a restart,
/// except where the system gives only a number of this boot.
fn disk(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    let named = rustix::fs::statvfs(path).ok()?.f_fsid;
    #[cfg(not(unix))]
    let named = 0;
    let number = || Some(file::id_following(path).ok()?.device);
    Some(named).filter(|id| *id != 0).or_else(number)
}

/// The checkout that the folder at `dir` is for, with the file system it was on.
fn checkout(dir: &Path) -> Option<(u64, PathBuf)> {
    let note = fs::read_to_string(dir.join(CHECKOUT)).ok()?;
    let (disk, root) = note.split_once('\n')?;
    Some((disk.parse().ok()?, root.into()))
}

/// Whether the checkout at `root`, which was on `at`, is gone: nothing is there, and the nearest
/// folder above that is there is on the same file system. Whatever cannot be read is not gone.
fn gone(root: &Path, at: u64) -> bool {
    for path in root.ancestors() {
        match path.symlink_metadata() {
            Ok(_) => return path != root && disk(path) == Some(at),
            Err(why) if why.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    false
}

/// When somebody last used the folder at `dir`. One without a lock is being made, or was not to the
/// end.
fn used(dir: &Path) -> Option<SystemTime> {
    let lock = dir.join(LOCK).metadata().or_else(|_| dir.metadata());
    lock.ok()?.modified().ok()
}

fn over(dir: &Path) -> bool {
    let age = used(dir).and_then(|at| at.elapsed().ok());
    age.is_some_and(|age| age > KEPT) || checkout(dir).is_some_and(|(at, root)| gone(&root, at))
}

fn alone(dir: &Path) -> Option<Vec<flock::FileLock>> {
    Some(vec![flock::FileLock::from_locked(locked(dir).ok()??)])
}

/// Whether the folder at `dir` is what a cleanup that did not end left.
pub fn is_left(dir: &Path) -> bool {
    let name = dir.file_name().unwrap_or_default();
    name.as_encoded_bytes().starts_with(REMOVED.as_bytes())
}

/// Does with each of `folders` what `rule` says, and finishes the removal of one that is left. It
/// goes on after a failure.
pub fn clean(folders: Vec<PathBuf>, rule: &Rule<'_>, how: How) -> Pruned {
    let (mut pruned, mut aside) = (Pruned::default(), Vec::new());
    let goes = |dir: &Path| is_left(dir) || (rule.goes)(dir);
    for dir in folders.into_iter().filter(|dir| goes(dir)) {
        let mut info = info(&dir);
        let held = if is_left(&dir) {
            Some(Vec::new())
        } else {
            (rule.hold)(&dir)
        };
        let Some(held) = held else {
            pruned.busy = true;
            continue;
        };
        // Somebody may have used it and ended since the first look.
        if !goes(&dir) {
            continue;
        }
        if matches!(how, How::Preview) {
            info.bytes = bytes(&dir);
            pruned.folders.push(info);
            continue;
        }
        let moved = set_aside(&dir);
        // Windows renames no folder in which a file is open, and so none that somebody takes now.
        #[cfg(windows)]
        let moved = moved.or_else(|_| {
            drop(held);
            set_aside(&dir)
        });
        #[cfg(not(windows))]
        drop(held);
        match moved {
            Ok(dir) => aside.push((dir, info)),
            Err(why) => pruned.failed.push(format!("{}: {why}", dir.display())),
        }
    }
    let until = how.until();
    for (dir, mut info) in aside {
        match delete(&dir, PIECES, until, &mut info.bytes) {
            Ok(whole) => pruned.unfinished |= !whole,
            Err(why) => {
                let why = format!("{} could not be removed: {why}", dir.display());
                pruned.failed.push(why);
                continue;
            }
        }
        pruned.folders.push(info);
    }
    (pruned.folders).sort_by_key(|folder| folder.last_used_unix_ms);
    pruned
}

/// Gives the folder at `dir` a name under which nobody but a cleanup finds it.
fn set_aside(dir: &Path) -> io::Result<PathBuf> {
    if is_left(dir) {
        return Ok(dir.to_owned());
    }
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let now = crate::time::now_ms();
    let aside = dir.with_file_name(format!("{REMOVED}{name}-{now}"));
    fs::rename(dir, &aside).map(|()| aside)
}

/// Removes what is at `path`, piece by piece, and adds to `freed` what each held. It says no when
/// the time `until` came first.
fn delete(path: &Path, pieces: u32, until: Option<Instant>, freed: &mut u64) -> io::Result<bool> {
    if until.is_some_and(|until| Instant::now() >= until) {
        return Ok(false);
    }
    let is_folder = path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    if is_folder && pieces > 0 {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            // What cannot be removed alone goes, or fails, with the folder below.
            if let Ok(false) = delete(&entry.path(), pieces - 1, until, freed) {
                return Ok(false);
            }
        }
    }
    let held = bytes(path);
    erase::whole(path)?;
    *freed += held;
    Ok(true)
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
        ..info(&dir)
    };
    let mut all: Vec<Info> = folders.into_iter().map(sized).collect();
    all.sort_by_key(|folder| folder.last_used_unix_ms);
    all
}

/// The folder at `dir` without its size.
fn info(dir: &Path) -> Info {
    let lock = dir.join(LOCK);
    let root = checkout(dir).map(|(_, root)| root.display().to_string());
    Info {
        id: dir.file_name().unwrap_or_default().to_string_lossy().into(),
        checkout: root.unwrap_or_default(),
        bytes: 0,
        last_used_unix_ms: used(dir).and_then(crate::time::unix_ms),
        busy: lock.exists() && flock::held(&lock) != Some(false),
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
