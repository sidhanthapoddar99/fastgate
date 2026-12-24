//! Inspect and retire only artifacts whose ownership fastgate can verify.

use fastgate_base::fs::{atomic, regular};
use fastgate_store::{Area, Home, ProjectId};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};

pub(crate) mod automatic;
pub use automatic::trim_passes;
mod step;
pub(crate) use step::step;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod portable;

#[cfg(target_os = "linux")]
pub use linux::{prune, status};
#[cfg(target_os = "linux")]
pub(crate) use linux::{record_disable_locked, with_ordinary, write_ordinary};
#[cfg(not(target_os = "linux"))]
pub use portable::{prune, status};
#[cfg(not(target_os = "linux"))]
pub(crate) use portable::{record_disable_locked, with_ordinary, write_ordinary};

pub(crate) const IGNORED_PENDING: &str = "ignored-pending.idx";
pub(crate) const ORDINARY: &str = "ordinary-v2";

#[derive(Clone, Copy)]
pub struct Policy {
    pub max_pass_bytes: u64,
    pub max_trace_bytes: u64,
}

fn digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

const PASS_LIMIT: &str = "max-pass-bytes";

fn saved_limit(dir: &Path) -> io::Result<Option<u64>> {
    let path = dir.join(PASS_LIMIT);
    // A decimal u64 takes at most 20 bytes.
    let bytes = regular::read(&path, 20)
        .map_err(|e| io::Error::other(format!("cannot read {}: {e:?}", path.display())))?;
    bytes
        .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
        .transpose()
}

/// Prune may run away from any checkout. Keep only this project's explicit override,
/// so changing the machine default still takes effect immediately for the others.
pub fn record_pass_limit(home: &Home, project: &ProjectId, limit: Option<u64>) -> io::Result<()> {
    let dir = home.path(Area::Cache).join(project.folder_name());
    if saved_limit(&dir)? == limit {
        return Ok(());
    }
    // Verify the project's claim before changing its store.
    let (dir, _) = home
        .project_dir(Area::Cache, project)
        .map_err(io::Error::other)?;
    let path = dir.join(PASS_LIMIT);
    match limit {
        Some(value) => {
            atomic::write_unflushed(&path, value.to_string().as_bytes()).map_err(io::Error::other)
        }
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        },
    }
}

#[derive(Serialize)]
pub struct Status {
    pub project: ProjectId,
    pub pass_bytes: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub trace_bytes: u64,
    pub run_bytes: u64,
    pub disabled: Vec<Disable>,
}

#[derive(Default, Debug, Serialize)]
pub struct Pruned {
    pub passes: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub traces: u64,
    pub bytes: u64,
    pub busy: bool,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Serialize)]
pub struct Disable {
    pub kind: &'static str,
    pub name: Option<String>,
    pub selector: String,
    pub disabled_at_unix_ms: i64,
    pub reason: String,
}

/// Why a target reuses nothing when its failure could not be written down in another way. An empty
/// marker, which fits on a full disk, says the same.
pub(crate) const NOT_WRITTEN: &str = "a failure could not be written down, such as on a full disk";

/// Why the marker at `marker` keeps its target from reuse. `None` when there is none, or when it
/// cannot be read.
pub(crate) fn disabled_reason(marker: &Path) -> Option<String> {
    let bytes = regular::read(marker, MAX_REASON).ok()??;
    if bytes.is_empty() {
        return Some(NOT_WRITTEN.to_owned());
    }
    let saved: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    saved.get("reason")?.as_str().map(str::to_owned)
}

/// The most bytes of a marker.
const MAX_REASON: usize = 16 << 10;

/// A disk on which nothing but a deletion works, or that has room for a few more files. No test can
/// fill one.
#[cfg(test)]
pub(crate) mod full {
    use std::cell::RefCell;
    use std::io;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// How many files still fit, for each thread that shares the disk.
    pub(crate) type Room = Arc<AtomicUsize>;

    thread_local!(static ROOM: RefCell<Option<Room>> = const { RefCell::new(None) });

    /// Fails while the disk is full. Asked before the store makes a file.
    pub(crate) fn refuse() -> io::Result<()> {
        let took = |room: &Room| {
            let one_less = |left: usize| left.checked_sub(1);
            room.try_update(Ordering::SeqCst, Ordering::SeqCst, one_less)
        };
        let full = ROOM.with_borrow(|room| room.as_ref().is_some_and(|room| took(room).is_err()));
        match full {
            true => Err(io::ErrorKind::StorageFull.into()),
            false => Ok(()),
        }
    }

    /// Does `step` with a full disk, for this thread alone.
    #[cfg(unix)]
    pub(crate) fn during<T>(step: impl FnOnce() -> T) -> T {
        with(&Room::default(), step)
    }

    /// Does `step` on a disk with `room`.
    #[cfg(unix)]
    pub(crate) fn with<T>(room: &Room, step: impl FnOnce() -> T) -> T {
        ROOM.set(Some(Arc::clone(room)));
        let done = step();
        ROOM.set(None);
        done
    }
}

#[derive(Clone, Copy)]
pub(crate) enum LockMode {
    Shared,
    Exclusive,
    TryExclusive,
}

pub(crate) fn target_marker(folder: &Path, target: &str) -> PathBuf {
    folder.join(format!(
        "disabled-{}",
        fastgate_base::hex::encode(Sha256::digest(target.as_bytes()))
    ))
}
