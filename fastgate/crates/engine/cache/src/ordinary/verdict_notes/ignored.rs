//! Optional evidence about ignored inputs. Only public rows are ever stored.

#[cfg(test)]
mod tests;
mod trace;

use super::{Results, VerdictKey, VerdictNote};
use crate::declared::Whole;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

type Entries = BTreeMap<String, [u8; 32]>;
const PART: &str = "ignored files";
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
        whole: &Whole,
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
            whole.ignored_files(),
            sensitive,
        );
    }

    pub fn ignored_changes(
        &self,
        root: &Path,
        target: &str,
        key: &VerdictKey,
        whole: Option<&Whole>,
        baseline: Option<&Baseline>,
    ) -> Option<Changes> {
        let old = baseline?;
        if key.parts.get(PART)? == &old.part {
            return None;
        }
        let now = whole?.ignored_files();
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
        whole: Option<&Whole>,
        origin: &str,
    ) -> bool {
        let previous = note.ignored_pass.take();
        let Some((part, whole)) = key.parts.get(PART).zip(whole) else {
            return false;
        };
        let count = whole.ignored_files().len();
        let changed = previous.as_ref().is_none_or(|old| old.part != *part);
        note.ignored_pass = Some(Baseline {
            origin: origin.to_owned(),
            part: part.clone(),
            count,
        });
        changed
    }
}

/// Use checkout spelling for the same protection rules on every platform.
pub fn visible_path(path: &Path, sensitive: impl Fn(&str) -> bool) -> Option<String> {
    let name = fastgate_base::path::slashes(path)?;
    (!protected(&name) && !sensitive(&name)).then_some(name)
}

fn protected(name: &str) -> bool {
    fastgate_base::forbidden(Path::new(name))
        || !fastgate_base::path::checkout_label(name.trim_end_matches('/'))
}

impl Changes {
    pub fn redact(&mut self, sensitive: impl Fn(&str) -> bool) {
        let before = self.paths.len();
        self.paths.retain(|entry| !sensitive(&entry.path));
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
