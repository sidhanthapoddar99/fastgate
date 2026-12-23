//! Optional evidence about ignored inputs. Only public rows are ever stored.

#[cfg(test)]
mod tests;
mod trace;

use super::{Results, VerdictKey, VerdictNote};
use crate::files::ignored::{Ignored, visible_ignored};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

type Entries = BTreeMap<String, [u8; 32]>;
/// The part of a key that holds the ignored files.
const PART: &str = "ignored files";
/// The part that holds those that count only because a step does not say what it reads.
pub const STEPS: &str = "ignored files that a step may read";
const MAX_SHOWN: usize = 8;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Baseline {
    origin: String,
    part: String,
    count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Changes {
    pub origin: String,
    pub partial: bool,
    pub paths: Vec<Entry>,
    /// A removal has no current path to display.
    #[serde(default, skip_serializing_if = "zero")]
    pub removed: usize,
    /// A lower bound when unnamed rows can have replaced each other.
    #[serde(default, skip_serializing_if = "zero")]
    pub protected: usize,
}

pub(super) fn zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    pub path: String,
    pub change: Change,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Changed,
}

impl Results {
    fn ignored_slot(&self, root: &Path, target: &str) -> PathBuf {
        let id = Self::memo_id(root, &format!("ignored evidence v1\0{target}"));
        self.folder.join(format!("files-{id}.idx"))
    }

    /// Only a fresh pass writes a trace. A busy or broken store loses detail.
    pub fn keep_ignored(
        &self,
        root: &Path,
        target: &str,
        note: &VerdictNote,
        ignored: &Ignored,
        sensitive: impl Fn(&str) -> bool,
    ) {
        let Some(baseline) = &note.ignored_pass else {
            return;
        };
        if baseline.count == 0 {
            return;
        }
        let _ = trace::write(
            &self.ignored_slot(root, target),
            &baseline.part,
            ignored.counted(),
            sensitive,
        );
    }

    pub fn ignored_changes(
        &self,
        root: &Path,
        target: &str,
        key: &VerdictKey,
        ignored: &Ignored,
        baseline: Option<&Baseline>,
    ) -> Option<Changes> {
        let old = baseline?;
        if part(key)? == old.part {
            return None;
        }
        let now = ignored.counted();
        let mut changes = Changes {
            origin: old.origin.clone(),
            ..Default::default()
        };
        if old.count == 0 {
            changes.compare(&[], now.iter());
        } else if trace::compare(&self.ignored_slot(root, target), old, now, &mut changes).is_none()
        {
            changes.partial = true;
        }
        Some(changes)
    }

    pub fn bind_ignored(
        &self,
        note: &mut VerdictNote,
        key: &VerdictKey,
        ignored: &Ignored,
        origin: &str,
    ) -> bool {
        let previous = note.ignored_pass.take();
        note.ignored_pass = Baseline::of(key, ignored, origin);
        let part = |pass: &Option<Baseline>| pass.as_ref().map(|pass| pass.part.clone());
        part(&note.ignored_pass) != part(&previous)
    }
}

impl Baseline {
    /// How a note names the pass that the run `origin` stored under `key`.
    pub fn of(key: &VerdictKey, ignored: &Ignored, origin: &str) -> Option<Self> {
        Some(Self {
            origin: origin.to_owned(),
            part: part(key)?,
            count: ignored.counted().len(),
        })
    }
}

/// What `key` says of every ignored file that counts.
fn part(key: &VerdictKey) -> Option<String> {
    let own = key.parts.get(PART)?;
    let Some(steps) = key.parts.get(STEPS) else {
        return Some(own.clone());
    };
    let both = Sha256::new_with_prefix(own).chain_update(steps);
    Some(fastgate_base::hex::encode(both.finalize()))
}

fn protected(name: &str) -> bool {
    !visible_ignored(name, |_| false)
}

impl Changes {
    pub fn redact(&mut self, sensitive: impl Fn(&str) -> bool) {
        let before = self.paths.len();
        self.paths
            .retain(|entry| visible_ignored(&entry.path, &sensitive));
        self.protected += before - self.paths.len();
    }

    /// An old anonymous row could match any unpaired current name. Only
    /// compare known pairs and report the remaining difference by count.
    fn with_omissions(&mut self, rows: &[(&str, &[u8; 32])], now: &Entries, old_count: usize) {
        let mut unpaired = now.len();
        for &(previous, digest) in rows {
            match now.get_key_value(previous) {
                None => self.removed += 1,
                Some((current, value)) => {
                    unpaired -= 1;
                    if value != digest {
                        self.push(current, Change::Changed);
                    }
                }
            }
        }
        self.count_unpaired(old_count - rows.len(), unpaired);
    }

    fn count_unpaired(&mut self, hidden: usize, unpaired: usize) {
        if self.partial {
            return;
        }
        self.removed += hidden.saturating_sub(unpaired);
        self.protected += unpaired.saturating_sub(hidden);
        if self.paths.is_empty() && self.removed == 0 && self.protected == 0 {
            self.protected = 1;
        }
        self.partial |= hidden > 0 && unpaired > 0;
    }

    fn compare<'a>(
        &mut self,
        old: &[(&str, &[u8; 32])],
        now: impl Iterator<Item = (&'a String, &'a [u8; 32])>,
    ) {
        let mut now = now.peekable();
        for &(path, digest) in old {
            while let Some((name, _)) = now.next_if(|(name, _)| name.as_str() < path) {
                if !self.push(name, Change::Added) {
                    return;
                }
            }
            match now.next_if(|(name, _)| name.as_str() == path) {
                None => self.removed += 1,
                Some((name, value)) if digest != value => {
                    if !self.push(name, Change::Changed) {
                        return;
                    }
                }
                Some(_) => (),
            }
        }
        for (path, _) in now {
            if !self.push(path, Change::Added) {
                return;
            }
        }
    }

    fn push(&mut self, path: &str, change: Change) -> bool {
        if self.paths.len() + self.protected == MAX_SHOWN {
            self.partial = true;
            return false;
        }
        if protected(path) {
            self.protected += 1;
        } else if path.len() > 512 {
            self.partial = true;
        } else {
            self.paths.push(Entry {
                path: path.to_owned(),
                change,
            });
        }
        true
    }
}
