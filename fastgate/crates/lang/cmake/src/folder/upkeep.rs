//! Which build folders stay, what they take on disk, and the removal of the others.

use super::{LOCK, OBJECTS, PASSES, USED, locked};
use crate::changes::walk;
use fastgate_base::fs::flock;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// How long a folder stays after its last run.
pub(crate) const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// One build folder, as a person who looks at the disk needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Info {
    pub id: String,
    /// The checkout it was built for.
    pub checkout: String,
    pub bytes: u64,
    pub last_used_unix_ms: Option<u64>,
    /// Whether a run has it.
    pub busy: bool,
}

/// The compiled files that the project's worktrees share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shared {
    pub bytes: u64,
    pub last_used_unix_ms: Option<u64>,
}

/// What a prune removed, or would remove.
#[derive(Debug, Default)]
pub struct Pruned {
    pub folders: Vec<Info>,
    pub shared: Option<Shared>,
    /// Whether a folder that had to go stayed because a run has it.
    pub busy: bool,
    /// What could not be removed, and why.
    pub failed: Vec<String>,
}

/// What became of one folder.
enum Fate {
    Stays,
    Busy,
    Goes,
}

/// Every build folder below `all`, the one used longest ago first.
pub fn list(all: &Path) -> Vec<Info> {
    let mut folders: Vec<Info> = folders(all).iter().map(|dir| info(dir)).collect();
    folders.sort_by_key(|folder| folder.last_used_unix_ms);
    folders
}

/// The shared compiled files below `all`, or `None` when no build shared any.
pub fn shared(all: &Path) -> Option<Shared> {
    let dir = all.join(OBJECTS);
    let used = dir.join(USED);
    used.is_file().then(|| Shared {
        bytes: bytes(&dir),
        last_used_unix_ms: time_of(&used),
    })
}

/// Removes the shared compiled files that no build used for [`KEPT`]. A build that starts at this
/// moment only compiles again what it does not find.
fn settle_shared(all: &Path, apply: bool) -> Result<bool, String> {
    let dir = all.join(OBJECTS);
    let used = fs::metadata(dir.join(USED)).and_then(|meta| meta.modified());
    let old = used.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEPT));
    if old && apply {
        super::remove(&dir, |path| fs::remove_dir_all(path))?;
        // The count beside the store goes with it. Only Unix keeps a store.
        #[cfg(unix)]
        crate::sharing::store::size::forget(&dir);
    }
    Ok(old)
}

/// Removes each folder below `all` that no run has and whose checkout is gone, or that no run took
/// for [`KEPT`]. Without `apply` it only says which. It goes on after a failure.
pub fn prune(all: &Path, apply: bool) -> Pruned {
    let mut pruned = Pruned::default();
    let shared = shared(all);
    match settle_shared(all, apply) {
        Ok(old) => pruned.shared = shared.filter(|_| old),
        Err(why) => pruned.failed.push(why),
    }
    for dir in folders(all) {
        let folder = info(&dir);
        match settle(&dir, apply) {
            Ok(Fate::Stays) => {}
            Ok(Fate::Busy) => pruned.busy = true,
            Ok(Fate::Goes) => pruned.folders.push(folder),
            Err(why) => pruned.failed.push(why),
        }
    }
    pruned
}

/// Does what [`prune`] does, and measures nothing, because every run starts with it. A folder that
/// cannot be removed stays for the next time.
pub(crate) fn expire(all: &Path) {
    // Where fastgate kept ccache's files before it had a store of its own.
    let _ = fs::remove_dir_all(all.join("ccache"));
    for dir in folders(all) {
        let _ = settle(&dir, true);
    }
    let _ = settle_shared(all, true);
}

/// Removes the folder at `dir` under its lock when nobody uses it, and only says so without
/// `apply`.
fn settle(dir: &Path, apply: bool) -> Result<Fate, String> {
    let failed = |why: std::io::Error| format!("{}: {why}", dir.display());
    if unused(dir) != Some(true) {
        return Ok(Fate::Stays);
    }
    let Some(_lock) = locked(dir).map_err(failed)? else {
        return Ok(Fate::Busy);
    };
    // A run may have taken it and ended since the first look.
    if unused(dir) != Some(true) {
        return Ok(Fate::Stays);
    }
    if apply {
        // The lock goes last, so what a removal that stops leaves is found again.
        super::remove(&dir.join("build"), |path| fs::remove_dir_all(path))?;
        fs::remove_dir_all(dir).map_err(failed)?;
    }
    Ok(Fate::Goes)
}

fn unused(dir: &Path) -> Option<bool> {
    let lock = dir.join(LOCK);
    let root = fs::read_to_string(&lock).ok()?;
    let age = fs::metadata(&lock).ok()?.modified().ok()?.elapsed();
    // A folder whose lock holds no path is being made right now.
    let gone = !root.is_empty() && !Path::new(&root).exists();
    Some(gone || age.is_ok_and(|age| age > KEPT))
}

fn folders(all: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(all).into_iter().flatten().flatten();
    let dirs = entries.filter(|entry| {
        let name = entry.file_name();
        name != OBJECTS && name != PASSES && entry.file_type().is_ok_and(|kind| kind.is_dir())
    });
    dirs.map(|entry| entry.path()).collect()
}

fn info(dir: &Path) -> Info {
    let lock = dir.join(LOCK);
    Info {
        id: dir.file_name().unwrap_or_default().to_string_lossy().into(),
        checkout: fs::read_to_string(&lock).unwrap_or_default(),
        bytes: bytes(dir),
        last_used_unix_ms: time_of(&lock),
        busy: flock::held(&lock) != Some(false),
    }
}

fn time_of(file: &Path) -> Option<u64> {
    let used = fs::metadata(file).and_then(|meta| meta.modified()).ok()?;
    let age = used.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(age.as_millis()).ok()
}

pub(crate) fn bytes(dir: &Path) -> u64 {
    let mut bytes = 0;
    // A file that goes while a build runs is no fault of this look.
    let _ = walk(dir, &mut |_, meta| bytes += meta.len());
    bytes
}
