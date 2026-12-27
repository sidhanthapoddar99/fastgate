//! The project's CMake build folders and the compiled files they share, for the cleanup of
//! fastgate's home.

use super::{DIGEST, OBJECTS, USED};
use fastgate_base::fs::upkeep::{self, Info, Look, Pruned, Rule};
use fastgate_base::time::unix_ms;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The folders where earlier versions kept the passes of single test programs, beside the build
/// folders. No run reads one any more.
const PASSES: [&str; 2] = ["program-passes", "passes"];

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
/// as long as `look` says. A build that starts at this moment only compiles again what it does not find.
/// What earlier versions left there goes too.
pub fn clean(all: &Path, look: &mut Look) -> (Pruned, Option<Shared>) {
    let mut pruned = upkeep::clean(folders(all), &Rule::OWNED, look);
    let dir = all.join(OBJECTS);
    let last = used(&dir);
    let rule = Rule {
        used: &used,
        hold: &|_| Some(Vec::new()),
        all: false,
    };
    let mut objects = upkeep::clean(vec![dir.clone()], &rule, look);
    if !matches!(look.how, upkeep::How::Preview) && !dir.exists() {
        // The count beside the store goes with it.
        fastgate_base::fs::size::forget(&dir);
    }
    let shared = objects.folders.pop().map(|folder| Shared {
        bytes: folder.bytes,
        last_used_unix_ms: last.and_then(unix_ms),
    });
    pruned.add(objects);
    pruned.add(drop_passes(all, look));
    (pruned, shared)
}

/// Removes the folders [`PASSES`] below `all`, however new they are. They are no builds, so what
/// goes counts by its bytes alone.
fn drop_passes(all: &Path, look: &mut Look) -> Pruned {
    let mut dirs = upkeep::folders(all);
    dirs.retain(|dir| PASSES.iter().any(|name| dir.ends_with(name)));
    let rule = Rule {
        used: &|_| None,
        hold: &|_| Some(Vec::new()),
        all: true,
    };
    let mut gone = upkeep::clean(dirs, &rule, look);
    let bytes: u64 = gone.folders.drain(..).map(|folder| folder.bytes).sum();
    gone.of_parts += bytes;
    gone
}

/// When a build last used the shared compiled files in `dir`.
fn used(dir: &Path) -> Option<SystemTime> {
    dir.join(USED).metadata().ok()?.modified().ok()
}

/// The build folders that fastgate made below `all`. Whatever else lies there is not looked into.
pub fn folders(all: &Path) -> Vec<PathBuf> {
    let mut dirs = upkeep::folders(all);
    let is_build = |dir: &Path| {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        upkeep::is_key(&name, 2 * DIGEST)
    };
    dirs.retain(|dir| upkeep::is_left(dir) || is_build(dir));
    dirs
}
