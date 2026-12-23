//! The project's CMake build folders and the compiled files they share, for the cleanup of
//! fastgate's home.

use super::{OBJECTS, PASSES, USED};
use fastgate_base::fs::upkeep::{self, How, Info, KEPT, Pruned, Rule};
use fastgate_base::time::unix_ms;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The compiled files that the project's worktrees share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shared {
    pub bytes: u64,
    pub last_used_unix_ms: Option<u64>,
}

/// Every build folder below `all`, the one used longest ago first.
pub fn list(all: &Path) -> Vec<Info> {
    upkeep::list(folders(all))
}

/// The shared compiled files below `all`, or `None` when no build shared any.
pub fn shared(all: &Path) -> Option<Shared> {
    let dir = all.join(OBJECTS);
    used(&dir).map(|at| Shared {
        bytes: upkeep::bytes(&dir),
        last_used_unix_ms: unix_ms(at),
    })
}

/// Cleans the build folders below `all`, and the shared compiled files when no build used them for
/// [`KEPT`]. A build that starts at this moment only compiles again what it does not find.
pub fn clean(all: &Path, how: How) -> (Pruned, Option<Shared>) {
    let mut pruned = upkeep::clean(folders(all), &Rule::OWNED, how);
    let dir = all.join(OBJECTS);
    let used = used(&dir);
    let old = |_: &Path| used.is_some_and(|at| at.elapsed().is_ok_and(|age| age > KEPT));
    let rule = Rule {
        goes: &old,
        hold: &|_| Some(Vec::new()),
    };
    let mut objects = upkeep::clean(vec![dir.clone()], &rule, how);
    if !dir.exists() {
        // The count beside the store goes with it.
        fastgate_base::fs::size::forget(&dir);
    }
    let shared = objects.folders.pop().map(|folder| Shared {
        bytes: folder.bytes,
        last_used_unix_ms: used.and_then(unix_ms),
    });
    pruned.add(objects);
    (pruned, shared)
}

/// When a build last used the shared compiled files in `dir`.
fn used(dir: &Path) -> Option<SystemTime> {
    dir.join(USED).metadata().ok()?.modified().ok()
}

fn folders(all: &Path) -> Vec<PathBuf> {
    let mut dirs = upkeep::folders(all);
    dirs.retain(|dir| {
        !dir.file_name()
            .is_some_and(|name| name == OBJECTS || name == PASSES)
    });
    dirs
}
