//! What a target loses when a fresh run of a stored pass gives another result: first every pass it
//! has, and the second time within a month its reuse, because one red run can be a flaky test and
//! two say that something decides the result that no key holds.

use super::verdict::purge;
use super::{Attempt, Results, VerdictKey, read, unavailable};
use crate::Unkeyable;
use crate::maintenance::{LockMode, record_disable_locked, with_ordinary};
use fastgate_base::fs::atomic;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

/// How long a target's first wrong pass is remembered, and how long a target that had two reuses
/// nothing. A person may have fixed the cause by then.
const MEMORY: Duration = Duration::from_secs(30 * 86_400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distrust {
    /// Every stored pass of the target is gone, and the next one counts again.
    Dropped,
    /// It was the second time, so the target reuses nothing for a month.
    Off,
}

impl Results {
    /// Deletes every stored pass of `target`, because its files moved during a run, and remembers
    /// that they do. It says nothing against the passes.
    pub fn forget_verdicts(&self, target: &str) -> Result<(), Unkeyable> {
        let forget = |marker: &Path| {
            let folder = marker.parent().ok_or(io::ErrorKind::InvalidInput)?;
            purge(folder, target)?;
            atomic::write_unflushed(&beside(marker, "moved-")?, b"").map_err(io::Error::other)
        };
        with_ordinary(&self.disabled(target), LockMode::Exclusive, forget)
            .and_then(|done: io::Result<()>| done)
            .map_err(unavailable)
    }

    /// Remembers that the run `id` failed over the files of `key`, beside the passes and for as
    /// long. The target's passes for other files stay. A store that cannot be written to keeps
    /// the passes of these too, and stores no other either.
    pub fn remember_failure(&self, key: &VerdictKey, id: &str) {
        if let Ok(id) = serde_json::to_vec(id) {
            let bytes = super::sealed::seal(&id);
            let _ = with_ordinary(&self.failure(key), LockMode::Shared, |path| {
                crate::maintenance::automatic::write(path, &bytes)
            });
        }
    }

    /// Makes each key find no pass from before the last failure that `failed` remembers, over the
    /// same files. The failure can be one of another part or another build, and still lie in what
    /// the keys are for.
    pub fn since_failure<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k mut VerdictKey>,
        failed: &VerdictKey,
    ) {
        if let Some(id) = self.failure_id(failed) {
            let suffix = format!(" since {id}");
            for key in keys {
                key.selector.push_str(&suffix);
            }
        }
    }

    fn failure_id(&self, failed: &VerdictKey) -> Option<String> {
        let path = self.failure(failed);
        if fs::symlink_metadata(&path).is_err_and(|why| why.kind() == io::ErrorKind::NotFound) {
            return None;
        }
        Some(read(&path).unwrap_or_default())
    }

    /// A second check must see the generation used to select the receipt.
    pub fn same_failure(&self, key: &VerdictKey, failed: &VerdictKey) -> bool {
        let last = self.failure_id(failed);
        last.as_deref() != Some("")
            && key.selector.split_once(" since ").map(|(_, id)| id) == last.as_deref()
    }

    fn failure(&self, key: &VerdictKey) -> PathBuf {
        self.entry(&format!("{} failed", key.selector))
    }

    /// Whether the files of `target` moved during a run of the last month.
    pub fn files_move(&self, target: &str) -> bool {
        beside(&self.disabled(target), "moved-").is_ok_and(|mark| remembered(&mark))
    }

    /// Deletes every stored pass of the attempt's target, because a fresh run of one of them, over
    /// the same files throughout, gave another result.
    pub fn distrust_verdict(&self, attempt: &Attempt, reason: &str) -> Result<Distrust, Unkeyable> {
        attempt.check_store(self)?;
        let distrust = |marker: &Path| {
            let folder = marker.parent().ok_or(io::ErrorKind::InvalidInput)?;
            purge(folder, &attempt.target)?;
            let doubt = beside(marker, "doubted-")?;
            if !remembered(&doubt) {
                atomic::write_unflushed(&doubt, reason.as_bytes()).map_err(io::Error::other)?;
                return Ok(Distrust::Dropped);
            }
            if marker.exists() && !remembered(marker) {
                fs::remove_file(marker)?;
            }
            record_disable_locked(marker, Some(&attempt.target), reason)?;
            Ok(Distrust::Off)
        };
        with_ordinary(&attempt.marker, LockMode::Exclusive, distrust)
            .and_then(|done: io::Result<Distrust>| done)
            .map_err(unavailable)
    }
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
