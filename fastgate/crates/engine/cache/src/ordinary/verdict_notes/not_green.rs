//! Which checks ended without a green result in a checkout, and were not green there since.
//!
//! A selection by the changed files asks what the change leads to. Once a change is committed over a
//! red check, no change leads there any more, and a gate would be green over a check that nobody
//! repaired. So each end that is not green leaves a file here, and only a green end takes it away.
//! What was seen in a checkout can only add to a selection: no file here lets a check rest.
//!
//! A check can go over parts alone: a linter over the changed files, and a Rust target over the
//! packages that a change reaches. Its file here names the parts that were not green, so a red one is
//! over when these are green, and it costs no more than these.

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
    /// The files or packages that were not green, or `None` for the whole check.
    pub parts: Option<BTreeSet<String>>,
}

/// How a check ended in a checkout.
#[derive(Debug)]
pub struct End<'a> {
    pub check: &'a str,
    /// The parts that this end speaks for, or `None` for the whole check.
    pub over: Option<Cow<'a, BTreeSet<String>>>,
    /// Those that were not green, or `None` for all that it speaks for.
    pub left: Option<Cow<'a, BTreeSet<String>>>,
}

impl<'a> End<'a> {
    /// The end of a check that was green over all of `over`.
    pub fn green(check: &'a str, over: Option<Cow<'a, BTreeSet<String>>>) -> Self {
        let left = Some(Cow::Owned(BTreeSet::new()));
        Self { check, over, left }
    }

    fn is_green(&self) -> bool {
        self.left.as_ref().is_some_and(|left| left.is_empty())
    }
}

/// Keeps the `ends` of a command in the checkout at `root`. Where nothing can be written, the passes
/// that a red end should have ended cannot be ended either, and the run tells of that.
pub fn keep((home, project): (&Home, &ProjectId), root: &Path, ends: &[End<'_>]) {
    let store = match Results::open_read_only(home, project) {
        Err(_) if ends.iter().any(|end| !end.is_green()) => Results::open_verdict(home, project),
        store => store,
    };
    let Ok(store) = store else { return };
    let mut told = ends
        .iter()
        .filter(|end| !end.is_green() || store.not_green_path(root, end.check).exists())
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
                parts: None,
            }),
        }
    }

    fn keep_end(&self, root: &Path, end: &End<'_>, now_ms: i64) -> io::Result<()> {
        let path = self.not_green_path(root, end.check);
        let known = self.not_green(root, end.check);
        match NotGreen::after(known, end, now_ms) {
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
    /// What is known after one more `end`: what was `known` of the parts that it does not speak for,
    /// and those that it left.
    fn after(known: Option<Self>, end: &End<'_>, now_ms: i64) -> Option<Self> {
        let since_ms = known.as_ref().map_or(now_ms, |known| known.since_ms);
        let left = end.left.as_deref().or(end.over.as_deref());
        let parts = match (known.map(|known| known.parts), end.over.as_deref()) {
            // One that was not green at all is not over with some of its parts.
            (Some(None), Some(_)) => None,
            (Some(Some(known)), Some(over)) => left.map(|left| &(&known - over) | left),
            (_, None) | (None, _) => left.cloned(),
        };
        let green = parts.as_ref().is_some_and(BTreeSet::is_empty);
        (!green).then_some(Self { since_ms, parts })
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
