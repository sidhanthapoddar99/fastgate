//! Which checks ended without a green result in a checkout, and were not green there since.
//!
//! A selection by the changed files asks what the change leads to. Once a change is committed over a
//! red check, no change leads there any more, and a gate would be green over a check that nobody
//! repaired. So each end that is not green leaves a file here, and only a green end takes it away.
//! What was seen in a checkout can only add to a selection: no file here lets a check rest.
//!
//! A check can go over the changed files alone, such as a linter. Its file names those that it was
//! not green over, because the whole check can find what nobody asked it for before.

use super::super::{Results, Stored, read};
use super::counted::checkout;
use fastgate_base::hex;
use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// What the name of each file starts with.
const NOT_GREEN: &str = "not-green-";

/// What a checkout knows of a check that is not green there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NotGreen {
    /// When the first of its ends since the last green one was, in milliseconds since 1970.
    pub since_ms: i64,
    /// The files that it was not green over, or `None` for the whole check.
    pub files: Option<BTreeSet<String>>,
}

/// How a check ended in a checkout.
#[derive(Debug)]
pub struct End<'a> {
    pub check: &'a str,
    pub green: bool,
    /// The files that a green check went over, or that another one was not green over. `None` for the
    /// whole check. A green end that proves less than that is no end to tell.
    pub files: Option<Cow<'a, BTreeSet<String>>>,
}

/// Keeps the `ends` of a command in the checkout at `root`. Where nothing can be written, the passes
/// that a red end should have ended cannot be ended either, and the run tells of that.
pub fn keep((home, project): (&Home, &ProjectId), root: &Path, ends: &[End<'_>]) {
    let store = match Results::open_read_only(home, project) {
        Err(_) if ends.iter().any(|end| !end.green) => Results::open_verdict(home, project),
        store => store,
    };
    let Ok(store) = store else { return };
    let mut told = ends
        .iter()
        .filter(|end| !end.green || store.not_green_path(root, end.check).exists())
        .peekable();
    if told.peek().is_none() {
        return;
    }
    let Ok(_turn) = store.turn(root) else { return };
    let now_ms = i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX);
    for end in told {
        let _ = store.keep_end(root, end, now_ms);
    }
}

impl Results {
    /// What is known of `check`, which is not green in the checkout at `root`, or `None` for one that
    /// is or that never ended there. A file that cannot be read speaks for the whole check.
    pub fn not_green(&self, root: &Path, check: &str) -> Option<NotGreen> {
        let path = self.not_green_path(root, check);
        match read(&path) {
            Stored::Nothing => None,
            Stored::Kept(known) => Some(known),
            Stored::Unreadable => Some(NotGreen {
                since_ms: written_ms(&path).unwrap_or_default(),
                files: None,
            }),
        }
    }

    fn keep_end(&self, root: &Path, end: &End<'_>, now_ms: i64) -> io::Result<()> {
        let path = self.not_green_path(root, end.check);
        let known = self.not_green(root, end.check);
        let left = match end.green {
            true => known.and_then(|known| known.after(end.files.as_deref())),
            false => Some(NotGreen::with(known, end.files.as_deref(), now_ms)),
        };
        match left {
            Some(left) => super::write_ordinary(&path, &serde_json::to_vec(&left)?),
            None => match fs::remove_file(path) {
                Err(why) if why.kind() != io::ErrorKind::NotFound => Err(why),
                _ => Ok(()),
            },
        }
    }

    fn not_green_path(&self, root: &Path, check: &str) -> PathBuf {
        let check = hex::encode(Sha256::digest(check.as_bytes()));
        self.folder
            .join(format!("{NOT_GREEN}{}-{check}.json", checkout(root)))
    }
}

impl NotGreen {
    /// What is known after one more end that is not green, over `files`.
    fn with(known: Option<Self>, files: Option<&BTreeSet<String>>, now_ms: i64) -> Self {
        let Some(known) = known else {
            return Self {
                since_ms: now_ms,
                files: files.cloned(),
            };
        };
        let both = known.files.zip(files);
        Self {
            files: both.map(|(older, files)| &older | files),
            ..known
        }
    }

    /// What is left after a green end over `files`.
    fn after(self, files: Option<&BTreeSet<String>>) -> Option<Self> {
        let green = files?;
        let Some(own) = &self.files else {
            return Some(self);
        };
        let left = own - green;
        let files = Some(left).filter(|left| !left.is_empty())?;
        Some(Self {
            files: Some(files),
            ..self
        })
    }
}

/// Whether the file `name` of the store says that a check is not green.
pub(in crate::ordinary) fn is_one(name: &str) -> bool {
    name.starts_with(NOT_GREEN) && name.ends_with(".json")
}

fn written_ms(path: &Path) -> Option<i64> {
    let at = fs::symlink_metadata(path).ok()?.modified().ok()?;
    i64::try_from(at.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

#[cfg(test)]
mod tests;
