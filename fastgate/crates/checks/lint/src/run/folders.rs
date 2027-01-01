//! The build folders in a project's lint cache, for the cleanup of fastgate's home. The hints of
//! skipped files there are no builds: every checkout shares them.
//!
//! An older fastgate gave each tool's folder a name from a hash alone. Such a folder cannot say
//! which checkout it is for, so only its age counts, and it goes only when no program uses a
//! file in it. The small locks and marks beside it stay, because two runs of an older fastgate may
//! still wait for each other there.

use super::build_dir::CHECKOUT;
use fastgate_base::fs::flock::FileLock;
use fastgate_base::fs::upkeep::{self, Info, Look, Pruned, Rule};
use fastgate_base::ignored::CARGO_LOCKS;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How the name of each folder of an older fastgate starts, before a hyphen and its 32 digits. Its
/// `clippy` folders are left out: each holds one link to the driver, and a run that uses it leaves
/// no trace there.
const OLDER: [&str; 3] = ["rust-checkout", "mypy", "bun-check"];
/// How deep below such a folder Cargo's locks lie: of a profile for another system in a folder of
/// its own.
const DEPTH: u32 = 4;

/// The rule of a folder of an older fastgate, which has no lock of its own.
const OF_OLDER: Rule<'static> = Rule {
    used: &used,
    hold: &hold,
    all: false,
};

/// Every build folder in the lint cache at `cache`.
fn folders(cache: &Path) -> Vec<PathBuf> {
    let mut all = upkeep::folders(cache);
    all.retain(|dir| named(dir, &[CHECKOUT]) || upkeep::is_left(dir) || is_older(dir));
    all
}

/// The build folders in the lint cache at `cache` that have a lock of their own.
pub fn owned(cache: &Path) -> Vec<PathBuf> {
    let mut all = folders(cache);
    all.retain(|dir| !is_older(dir));
    all
}

/// The build folders of an older fastgate in the lint cache at `cache`, each with the rule by which
/// it goes.
pub fn older(cache: &Path) -> Vec<(PathBuf, Rule<'static>)> {
    let older = upkeep::folders(cache).into_iter();
    let older = older.filter(|dir| is_older(dir));
    older.map(|dir| (dir, OF_OLDER)).collect()
}

/// Whether the name of `dir` is one of `starts`, a hyphen and 32 digits.
fn named(dir: &Path, starts: &[&str]) -> bool {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let Some((start, key)) = name.rsplit_once('-') else {
        return false;
    };
    starts.contains(&start) && upkeep::is_key(key, 32)
}

fn is_older(dir: &Path) -> bool {
    named(dir, &OLDER)
}

/// Every build folder in the lint cache at `cache` with its size, the one used longest ago first.
pub fn list(cache: &Path) -> Vec<Info> {
    let mut all = upkeep::list(folders(cache));
    for folder in &mut all {
        let dir = cache.join(&folder.id);
        if is_older(&dir) {
            folder.last_used_unix_ms = used(&dir).and_then(fastgate_base::time::unix_ms);
        } else if !upkeep::is_left(&dir) {
            // Checks share a folder, which only a lock for one alone tells.
            folder.busy = matches!(upkeep::locked(&dir), Ok(None));
        }
    }
    all.sort_by_key(|folder| folder.last_used_unix_ms);
    all
}

/// Cleans the lint cache at `cache`. With `all_older`, each folder of an older fastgate goes that no
/// program uses, however new it is.
pub fn clean(cache: &Path, all_older: bool, look: &mut Look) -> Pruned {
    let mut pruned = upkeep::clean(owned(cache), &Rule::OWNED, look);
    for (dir, rule) in older(cache) {
        let rule = Rule {
            all: all_older,
            ..rule
        };
        pruned.add(upkeep::clean(vec![dir], &rule, look));
    }
    pruned
}

/// When a tool last used the older folder at `dir`: the newest time in it or on the mark beside it.
/// Cargo writes deep below, and one that builds nothing only reads, so the time of the last read of
/// a file counts too.
fn used(dir: &Path) -> Option<SystemTime> {
    let beside = times(&dir.with_extension("judged"));
    newest(dir).max(beside)
}

fn newest(path: &Path) -> Option<SystemTime> {
    let below = fs::read_dir(path).into_iter().flatten().flatten();
    let below = below.map(|entry| match entry.file_type() {
        Ok(kind) if kind.is_dir() => newest(&entry.path()),
        _ => times(&entry.path()),
    });
    below.chain([times(path)]).max().flatten()
}

fn times(path: &Path) -> Option<SystemTime> {
    let meta = path.symlink_metadata().ok()?;
    // Whoever looks through the home reads its folders.
    let read = meta.accessed().ok().filter(|_| !meta.is_dir());
    meta.modified().ok().max(read)
}

/// Holds the older folder at `dir` as the tools that use it do: each profile as Cargo does, and
/// another tool's folder by the lock beside it.
fn hold(dir: &Path) -> Option<Vec<FileLock>> {
    if upkeep::opened::below(dir) {
        return None;
    }
    let mut locks = vec![dir.with_extension("lock")];
    cargo_locks(dir, DEPTH, &mut locks);
    locks.retain(|path| path.is_file());
    let lock = |path: PathBuf| FileLock::try_exclusive(File::open(path).ok()?).ok();
    locks.into_iter().map(lock).collect()
}

fn cargo_locks(dir: &Path, depth: u32, found: &mut Vec<PathBuf>) {
    found.extend(CARGO_LOCKS.map(|name| dir.join(name)));
    if depth > 0 {
        for folder in upkeep::folders(dir) {
            cargo_locks(&folder, depth - 1, found);
        }
    }
}

#[cfg(test)]
mod tests;
