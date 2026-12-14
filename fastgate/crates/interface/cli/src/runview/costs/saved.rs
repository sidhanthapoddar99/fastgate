//! When the newest uncommitted file was saved, looked up beside the command, which never waits for it.

use fastgate_workspace::git::Repo;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

/// The answer, once it is there.
#[derive(Debug, Clone, Default)]
pub(crate) struct LastSave(Arc<OnceLock<i64>>);

impl LastSave {
    /// Starts to look in a checkout. The caller starts git itself, so a report always counts it.
    pub(crate) fn look(repo: Option<&Repo>) -> Self {
        let found = Self::default();
        if let Some(listing) = repo.and_then(|repo| repo.uncommitted().ok()) {
            let answer = found.clone();
            std::thread::spawn(move || {
                if let Some(saved) = listing.paths().and_then(|paths| newest(&paths)) {
                    let _ = answer.0.set(saved);
                }
            });
        }
        found
    }

    /// The time in milliseconds since the Unix epoch, when it is known by now.
    pub(super) fn known(&self) -> Option<i64> {
        self.0.get().copied()
    }
}

/// A deleted file has no time any more, so it does not count.
fn newest(paths: &[PathBuf]) -> Option<i64> {
    let saved = |path| std::fs::symlink_metadata(path).ok()?.modified().ok();
    let last = paths.iter().filter_map(saved).max()?;
    i64::try_from(last.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}
