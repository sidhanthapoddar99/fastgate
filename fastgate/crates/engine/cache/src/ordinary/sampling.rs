//! What a target loses with all its passes. When a fresh run of a stored pass gives another result,
//! it first loses every pass it has, and the second time within a month its reuse, because one red
//! run can be a flaky test and two say that something decides the result that no key holds.

use super::{Results, unavailable};
use crate::Unkeyable;
use crate::maintenance::record_disable_locked;
use crate::maintenance::{LockMode, target_marker, with_ordinary};
use fastgate_base::fs::atomic;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

/// How long a target's first wrong pass is remembered, and how long a target that had two reuses
/// nothing. A person may have fixed the cause by then.
const MEMORY: Duration = Duration::from_secs(30 * 86_400);

/// What the names of the files begin with that remember the first wrong pass of a target, and that its
/// files moved.
const DOUBTED: &str = "doubted-";
const MOVED: &str = "moved-";

/// Why a target loses every pass it has.
#[derive(Clone, Copy, Debug)]
pub enum Why<'a> {
    /// Its files moved during a run. That says nothing against the passes, and the store remembers
    /// that they move.
    Moved,
    /// Verification found a different result over unchanged inputs.
    Disagreed(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distrust {
    /// Every stored pass of the target is gone, and the next one counts again.
    Dropped,
    /// It was the second time, so the target reuses nothing for a month.
    Off,
}

impl Results {
    /// A repeated disagreement disables reuse independently of which work is asked for.
    pub fn reuse_allowed(&self, target: &str) -> Result<(), String> {
        let marker = target_marker(&self.folder, target);
        if remembered(&marker) {
            return Err("fresh runs of the target disagreed with its stored passes twice, so it reuses none for 30 days".into());
        }
        Ok(())
    }

    pub fn take_back(&self, target: &str, why: Why<'_>) -> Result<Distrust, Unkeyable> {
        let marker = target_marker(&self.folder, target);
        with_ordinary(&marker, LockMode::Exclusive, |marker| match why {
            Why::Moved => {
                remember(&beside(marker, MOVED)?, b"")?;
                Ok(Distrust::Dropped)
            }
            Why::Disagreed(text) => distrust(marker, target, text),
        })
        .map_err(unavailable)?
        .map_err(unavailable)
    }

    /// Whether the files of `target` moved during a run of the last month.
    pub fn files_move(&self, target: &str) -> bool {
        beside(&target_marker(&self.folder, target), MOVED).is_ok_and(|mark| remembered(&mark))
    }
}

/// Remembers the first wrong pass of `target`, and turns its reuse off at the second.
fn distrust(marker: &Path, target: &str, reason: &str) -> io::Result<Distrust> {
    let doubt = beside(marker, DOUBTED)?;
    if !remembered(&doubt) {
        remember(&doubt, reason.as_bytes())?;
        return Ok(Distrust::Dropped);
    }
    if marker.exists() && !remembered(marker) {
        fs::remove_file(marker)?;
    }
    record_disable_locked(marker, Some(target), reason)?;
    Ok(Distrust::Off)
}

fn remember(path: &Path, text: &[u8]) -> io::Result<()> {
    let written = atomic::write_unflushed(path, text);
    written.map(drop).map_err(io::Error::other)
}

/// The file of the same target as `marker` whose name begins with `kind`.
fn beside(marker: &Path, kind: &str) -> io::Result<PathBuf> {
    let name = marker.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let name = name.to_string_lossy().replacen("disabled-", kind, 1);
    Ok(marker.with_file_name(name))
}

/// Whether the marker at `path` is there and still counts. One whose age cannot be read does.
pub(crate) fn remembered(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(entry) => {
            let age = entry.modified().ok().and_then(|at| at.elapsed().ok());
            age.is_none_or(|age| age < MEMORY)
        }
        Err(why) => why.kind() != io::ErrorKind::NotFound,
    }
}
