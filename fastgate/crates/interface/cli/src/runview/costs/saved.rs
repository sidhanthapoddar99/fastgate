//! How many uncommitted files a checkout has and when the newest was saved, looked up beside the
//! command, which never waits for it.

use fastgate_workspace::git::Repo;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

/// The answer, once it is there.
#[derive(Debug, Clone, Default)]
pub(crate) struct LastSave(Arc<OnceLock<Uncommitted>>);

/// The files of a checkout that differ from its commit, those that Git ignores left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Uncommitted {
    /// `None` when nobody knows, which is not none.
    pub files: Option<u32>,
    /// When the newest was saved, in milliseconds since the Unix epoch. `None` when nobody knows,
    /// or only deleted files are among them.
    pub saved_ms: Option<i64>,
}

impl LastSave {
    /// Starts to look in a checkout. The caller starts git itself, so a report always counts it.
    pub(crate) fn look(repo: Option<&Repo>) -> Self {
        let found = Self::default();
        if let Some(listing) = repo.and_then(|repo| repo.uncommitted().ok()) {
            let answer = found.clone();
            std::thread::spawn(move || {
                if let Some(paths) = listing.paths() {
                    let _ = answer.0.set(Uncommitted {
                        files: u32::try_from(paths.len()).ok(),
                        saved_ms: newest(&paths),
                    });
                }
            });
        }
        found
    }

    /// What is known by now.
    pub(super) fn known(&self) -> Uncommitted {
        self.0.get().copied().unwrap_or_default()
    }
}

/// A deleted file has no time any more, so it does not count.
fn newest(paths: &[PathBuf]) -> Option<i64> {
    let saved = |path| std::fs::symlink_metadata(path).ok()?.modified().ok();
    let last = paths.iter().filter_map(saved).max()?;
    i64::try_from(last.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}
