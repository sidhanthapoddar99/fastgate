//! The ledger of one Cargo output folder's funded builds, in a run's own folder.
//!
//! The run's whole Rust targets that write one output folder lend each other their threads for
//! their Cargo builds. Cargo builds one folder at a time, so a target that waits for another's
//! build has idle threads, and the build may use them. A thread runs one thing at a time, so a
//! build may use only the threads the folder holds that no target uses for its own work.
//!
//! The coordinator records each target it starts into the ledger with the threads it holds, before
//! the target's worker starts, and records when those threads no longer fund the folder's builds.
//! A target that runs its own work on its threads, such as its cases, holds its `using` lock until
//! it leaves the run's case pool. A build reads the ledger while it holds the folder's build lock,
//! which keeps every other funded build of the folder out, and takes every recorded thread that is
//! not used: its own, and those of the targets that wait. The coordinator gives a target's threads
//! back to the lease only when no build that may have counted them still runs.
//!
//! A target that waits for its group's one build marks itself as using its threads before it
//! waits, because its slots and its early cases may run while it waits, and it follows the group:
//! only that group's build counts its threads, as those of a target that waits for it.
//!
//! The folder holds, for member `m`, which is the target's run ID, and group record `g`:
//! - `joined-<threads>-m`: made by the coordinator before `m` starts.
//! - `left-m`: made by the coordinator once `m`'s threads no longer fund any build.
//! - `using-m`: locked by `m` while its own work runs on its threads.
//! - `follows-g-m`: locked by `m` while it waits for group `g`'s build.
//! - `build.lock`: locked by whichever member's funded build runs.
//! - `building-g`: locked, beside `build.lock`, by the funded build of group `g`.

use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_run::folder::Folder;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::TryLockError;
use std::path::PathBuf;

/// The run folder's child that holds one ledger per output folder. A target's name never starts
/// with a dot, so it never meets a target's own folder.
const FOLDER: &str = ".fastgate-funded-builds";
const JOINED: &str = "joined-";
const LEFT: &str = "left-";
const USING: &str = "using-";
const FOLLOWS: &str = "follows-";
const BUILD: &str = "build.lock";
const BUILDING: &str = "building-";

/// One output folder's ledger.
pub struct Ledger {
    folder: Folder,
}

/// What the ledger shows one member's build: the threads it may use and those others use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Idle {
    /// The member's own threads.
    pub own: u32,
    /// The threads the folder holds that no other member uses: the member's own and those of the
    /// members that wait.
    pub free: u32,
    /// The threads other members use for their own work.
    pub used: u32,
}

impl Ledger {
    /// The ledger of output folder `key` in the run's folder `run`, made when it is missing.
    pub fn make(run: &Folder, key: &str) -> Result<Self, String> {
        let top = child(run, FOLDER)?;
        Ok(Self {
            folder: child(&top, key)?,
        })
    }

    /// The ledger of output folder `key` that the coordinator made in the run's folder `run`.
    pub fn find(run: &Folder, key: &str) -> Result<Self, String> {
        let path = run.path().join(FOLDER).join(key);
        Folder::open_private(&path).map(|folder| Self { folder })
    }

    /// Records that `member` holds `threads` threads of the lease for the folder's builds.
    pub fn join(&self, member: &str, threads: u32) -> Result<(), String> {
        named(member)?;
        self.folder
            .new_file(&format!("{JOINED}{threads}-{member}"))
            .map(drop)
    }

    /// Records that `member`'s threads fund none of the folder's builds from now on.
    pub fn leave(&self, member: &str) -> Result<(), String> {
        named(member)?;
        let name = format!("{LEFT}{member}");
        if self.folder.path().join(&name).exists() {
            return Ok(());
        }
        self.folder.new_file(&name).map(drop)
    }

    /// Whether `member` runs its own work on its threads now, or `None` when it cannot be told.
    pub fn uses(&self, member: &str) -> Option<bool> {
        named(member).ok()?;
        self.marked(&format!("{USING}{member}"))
    }

    /// Whether someone holds the lock `name` of the folder, which is free when it was never made.
    fn marked(&self, name: &str) -> Option<bool> {
        let path = self.folder.path().join(name);
        if !path.exists() {
            return Some(false);
        }
        held(&path)
    }

    /// Whether `member` may still build, or wait for its group's build: it does not use its
    /// threads, or it follows a group. `None` when it cannot be told.
    pub fn waits(&self, member: &str) -> Option<bool> {
        if !self.uses(member)? {
            return Some(true);
        }
        let suffix = format!("-{member}");
        for entry in std::fs::read_dir(self.folder.path()).ok()? {
            let name = entry.ok()?.file_name();
            let name = name.to_str().unwrap_or_default();
            if name.starts_with(FOLLOWS) && name.ends_with(&suffix) && self.marked(name)? {
                return Some(true);
            }
        }
        Some(false)
    }

    /// Marks `member` as following group `g`'s build, until the lock is dropped.
    pub fn follows(&self, member: &str, group: &str) -> Result<FileLock, String> {
        self.exclusive(&format!("{FOLLOWS}{}-{}", plain(group)?, plain(member)?))
    }

    /// Marks the folder's funded build that runs now as group `g`'s, until the lock is dropped.
    pub fn builds(&self, group: &str) -> Result<FileLock, String> {
        self.exclusive(&format!("{BUILDING}{}", plain(group)?))
    }

    /// Whether a member that follows group `g` may lend its threads and start its early cases:
    /// no funded build of the folder runs, or the one that runs is `g`'s, which counts them. `None`
    /// when it cannot be told.
    pub fn settled(&self, group: &str) -> Option<bool> {
        if !held(&self.lock())? {
            return Some(true);
        }
        self.marked(&format!("{BUILDING}{}", plain(group).ok()?))
    }

    fn exclusive(&self, name: &str) -> Result<FileLock, String> {
        let file = open_lock_file(&self.folder.path().join(name)).map_err(|why| why.to_string())?;
        FileLock::try_exclusive(file).map_err(|_| format!("another process holds `{name}`"))
    }

    /// Whether a funded build of the folder may run now: its lock is held, or cannot be tried.
    pub fn building(&self) -> bool {
        held(&self.lock()) != Some(false)
    }

    /// The lock every funded build of the folder holds while it runs.
    pub fn lock(&self) -> PathBuf {
        self.folder.path().join(BUILD)
    }

    /// Marks `member` as running its own work on its threads, until the lock is dropped.
    pub fn using(&self, member: &str) -> Result<FileLock, String> {
        named(member)?;
        let path = self.folder.path().join(format!("{USING}{member}"));
        let file = open_lock_file(&path).map_err(|why| why.to_string())?;
        FileLock::try_exclusive(file)
            .map_err(|_| format!("another process marks `{member}` as running its own work"))
    }

    /// What the ledger shows `member`'s build, read while the build holds the folder's lock. The
    /// build of group `group`, when it is one, also counts the threads of the members that follow
    /// it. An error when `member` is not in the ledger or has left it, or a record cannot be read,
    /// because the build could then count threads that are in use.
    pub fn idle(&self, member: &str, group: Option<&str>) -> Result<Idle, String> {
        let mut joined = BTreeMap::new();
        let mut left = BTreeSet::new();
        let entries = std::fs::read_dir(self.folder.path()).map_err(|why| why.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|why| why.to_string())?;
            let name = entry.file_name();
            let name = name.to_str().unwrap_or_default();
            if let Some(rest) = name.strip_prefix(JOINED) {
                let (threads, who) = rest
                    .split_once('-')
                    .and_then(|(threads, who)| Some((threads.parse::<u32>().ok()?, who)))
                    .ok_or_else(|| format!("the ledger holds an unreadable record `{name}`"))?;
                joined.insert(who.to_owned(), threads);
            } else if let Some(who) = name.strip_prefix(LEFT) {
                left.insert(who.to_owned());
            }
        }
        let Some(&own) = joined.get(member).filter(|_| !left.contains(member)) else {
            return Err(format!("`{member}` holds no threads in the ledger"));
        };
        let (mut free, mut used) = (own, 0u32);
        for (who, threads) in joined.iter().filter(|(who, _)| !left.contains(*who)) {
            if who == member {
                continue;
            }
            let follows = group.map(|group| self.marked(&format!("{FOLLOWS}{group}-{who}")));
            match (follows, self.uses(who)) {
                (Some(Some(true)), _) | (_, Some(false)) => free = free.saturating_add(*threads),
                (Some(Some(false)) | None, Some(true)) => used = used.saturating_add(*threads),
                _ => return Err(format!("whether `{who}` uses its threads cannot be read")),
            }
        }
        Ok(Idle { own, free, used })
    }
}

/// The child folder `name` of `parent`, made when it is missing.
fn child(parent: &Folder, name: &str) -> Result<Folder, String> {
    let path = parent.path().join(name);
    Folder::open_private(&path)
        .or_else(|_| parent.claim_child(name))
        .or_else(|_| Folder::open_private(&path))
}

/// Whether someone holds the lock at `path`, or `None` when it cannot be told. A free lock is
/// released at once, so a look never keeps it.
fn held(path: &std::path::Path) -> Option<bool> {
    let file = open_lock_file(path).ok()?;
    match FileLock::try_exclusive(file) {
        Ok(_free) => Some(false),
        Err(TryLockError::WouldBlock) => Some(true),
        Err(TryLockError::Error(_)) => None,
    }
}

/// `name`, when it is one plain file name.
fn plain(name: &str) -> Result<&str, String> {
    named(name).map(|()| name)
}

/// A member name that is one plain file name, as a run ID is.
fn named(member: &str) -> Result<(), String> {
    let plain = !member.is_empty()
        && member
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && member.as_bytes()[0].is_ascii_alphanumeric();
    if plain {
        Ok(())
    } else {
        Err(format!("`{member}` is not a member name"))
    }
}

#[cfg(test)]
mod tests;
