//! What a target loses with all its passes. When a fresh run of a stored pass gives another result,
//! it first loses every pass it has, and the second time within a month its reuse, because one red
//! run can be a flaky test and two say that something decides the result that no key holds.

use super::super::{Results, unavailable};
use super::record::{Owned, owned, purge};
use crate::Unkeyable;
use crate::maintenance::{LockMode, record_disable_locked, with_ordinary};
use fastgate_base::fs::atomic;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

/// How long a target's first wrong pass is remembered, and how long a target that had two reuses
/// nothing. A person may have fixed the cause by then.
const MEMORY: Duration = Duration::from_secs(30 * 86_400);

/// Why a target loses every pass it has.
#[derive(Clone, Copy, Debug)]
pub enum Why<'a> {
    /// Its files moved during a run. That says nothing against the passes, and the store remembers
    /// that they move.
    Moved,
    /// A fresh run of one of them, over the same files throughout, gave another result. The text
    /// tells a person of it when the target reuses nothing from then on.
    Disagreed(&'a str),
    /// The run of this name failed over files that nobody knows any more. So a pass that a run under
    /// way in any checkout stores later counts for nothing either.
    Red(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distrust {
    /// Every stored pass of the target is gone, and the next one counts again.
    Dropped,
    /// It was the second time, so the target reuses nothing for a month.
    Off,
}

impl Results {
    /// Deletes every stored pass of `target`.
    pub fn take_back(&self, target: &str, why: Why<'_>) -> Result<Distrust, Unkeyable> {
        if let Why::Red(run) = why {
            // The mark comes first: a pass that such a run stores later has a key that no look makes.
            self.end_all(target, run);
        }
        let known = owned(&self.folder, target, &Owned::new()).map_err(unavailable)?;
        let take = |marker: &Path| {
            let folder = marker.parent().ok_or(io::ErrorKind::InvalidInput)?;
            purge(folder, target, &known)?;
            match why {
                Why::Moved => remember(&beside(marker, "moved-")?, b"")?,
                Why::Disagreed(reason) => return distrust(marker, target, reason),
                Why::Red(_) => {}
            }
            Ok(Distrust::Dropped)
        };
        with_ordinary(&self.disabled(target), LockMode::Exclusive, take)
            .and_then(|done: io::Result<Distrust>| done)
            .map_err(unavailable)
    }

    /// Whether the files of `target` moved during a run of the last month.
    pub fn files_move(&self, target: &str) -> bool {
        beside(&self.disabled(target), "moved-").is_ok_and(|mark| remembered(&mark))
    }
}

/// Remembers the first wrong pass of `target`, and turns its reuse off at the second.
fn distrust(marker: &Path, target: &str, reason: &str) -> io::Result<Distrust> {
    let doubt = beside(marker, "doubted-")?;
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
