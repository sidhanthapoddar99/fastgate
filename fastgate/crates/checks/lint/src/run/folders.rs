//! The build folders in a project's lint cache, for the cleanup of fastgate's home. The hints of
//! skipped files there are no builds: every checkout shares them.
//!
//! An older fastgate gave each tool's folder a name from a hash alone. Such a folder cannot say
//! which checkout it is for, so only its age counts.

use super::build_dir::CHECKOUT;
use fastgate_base::fs::flock::FileLock;
use fastgate_base::fs::upkeep::{self, How, Info, Pruned, Rule};
use fastgate_base::ignored::CARGO_LOCKS;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How the name of each folder of an older fastgate starts, before its 32 digits.
const OLDER: [&str; 4] = ["rust-checkout-", "clippy-", "mypy-", "bun-check-"];
/// How deep below such a folder Cargo's locks lie: of a profile for another system in a folder of
/// its own.
const DEPTH: u32 = 4;

/// Every build folder in the lint cache at `cache`.
fn folders(cache: &Path) -> Vec<PathBuf> {
    let mut all = upkeep::folders(cache);
    all.retain(|dir| named(dir, &[CHECKOUT]) || upkeep::is_left(dir) || is_older(dir));
    all
}

fn named(path: &Path, starts: &[&str]) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    starts.iter().any(|start| name.starts_with(start))
}

fn is_older(path: &Path) -> bool {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let key = OLDER.iter().find_map(|start| name.strip_prefix(start));
    key.is_some_and(|key| key.len() == 32 && key.bytes().all(|ch| ch.is_ascii_hexdigit()))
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

/// Cleans the lint cache at `cache`. An older fastgate's folder goes after `days` without use, and
/// one day more, because the system notes when a file is read only once a day.
pub fn clean(cache: &Path, days: u32, how: How) -> Pruned {
    let (older, own) = folders(cache).into_iter().partition(|dir| is_older(dir));
    let mut pruned = upkeep::clean(own, &Rule::OWNED, how);
    let kept = Duration::from_secs(u64::from(days + 1) * 24 * 60 * 60);
    let old = |dir: &Path| {
        let age = used(dir).and_then(|at| at.elapsed().ok());
        age.is_some_and(|age| age > kept)
    };
    let rule = Rule {
        goes: &old,
        hold: &hold,
    };
    pruned.add(upkeep::clean(older, &rule, how));
    if !matches!(how, How::Preview) {
        remove_marks(cache);
    }
    pruned
}

/// When a tool last used the older folder at `dir`: the newest time in it or on the mark beside it.
/// A Cargo that builds nothing only reads, so the time of the last read counts too.
fn used(dir: &Path) -> Option<SystemTime> {
    let inside = fs::read_dir(dir).into_iter().flatten().flatten();
    let paths = inside.map(|entry| entry.path());
    let times = |path: PathBuf| {
        let meta = path.symlink_metadata().ok()?;
        // Whoever looks through the home reads its folders.
        let read = meta.accessed().ok().filter(|_| !meta.is_dir());
        meta.modified().ok().max(read)
    };
    let beside = [dir.to_owned(), dir.with_extension("judged")];
    paths.chain(beside).filter_map(times).max()
}

/// Holds the older folder at `dir` as the tools that use it do: each profile as Cargo does, and
/// another tool's folder by the lock beside it.
fn hold(dir: &Path) -> Option<Vec<FileLock>> {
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

/// Removes the locks and marks that lay beside older folders which are gone. An older fastgate
/// takes the lock before it makes the folder.
fn remove_marks(cache: &Path) {
    let entries = fs::read_dir(cache).into_iter().flatten().flatten();
    for path in entries.map(|entry| entry.path()) {
        let dir = path.with_extension("");
        if path != dir
            && is_older(&path)
            && let Some(_held) = hold(&dir)
            && !dir.exists()
        {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests;
