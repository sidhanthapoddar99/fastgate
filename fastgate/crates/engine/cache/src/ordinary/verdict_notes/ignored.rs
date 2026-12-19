//! Optional evidence about ignored inputs. Only public rows are ever stored.

#[cfg(test)]
mod tests;
mod trace;

use super::{Results, VerdictKey, VerdictNote};
use crate::declared::Whole;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

type Entries = BTreeMap<String, [u8; 32]>;
const PART: &str = "ignored files";
const MAX_SHOWN: usize = 8;
// Trace pruning may remove both the public rows and their note before a
// secret rotates. This one empty project marker carries no file identity.
const PRIVATE: &str = ".ignored-private";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Baseline {
    origin: String,
    part: String,
    count: usize,
    /// A later run can no longer recognise a rotated secret. Only names
    /// proved public by the previous trace can then be carried forward.
    restricted: bool,
    #[serde(skip)]
    public: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Changes {
    pub origin: String,
    pub partial: bool,
    pub paths: Vec<Entry>,
    /// A lower bound when unnamed rows can have replaced each other.
    #[serde(default, skip_serializing_if = "zero")]
    pub protected: usize,
}

fn zero(n: &usize) -> bool {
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
    Removed,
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
        note: &mut VerdictNote,
        whole: &Whole,
        sensitive: impl Fn(&str) -> bool,
    ) {
        let Some(baseline) = &mut note.ignored_pass else {
            return;
        };
        if baseline.count == 0 {
            return;
        }
        let public = std::mem::take(&mut baseline.public);
        let restricted = baseline.restricted;
        let marked = std::cell::OnceCell::new();
        let hide = |name: &str| {
            if sensitive(name) {
                marked.get_or_init(|| {
                    let _ = std::fs::File::create_new(self.folder.join(PRIVATE));
                });
                return true;
            }
            restricted && !public.contains(name)
        };
        baseline.restricted = trace::write(
            &self.ignored_slot(root, target),
            &baseline.part,
            whole.ignored_files(),
            hide,
        )
        .unwrap_or(true);
    }

    /// Consult the previous trace once, even when only a declared creation
    /// after the lookup might replace a protected map.
    pub fn ignored_changes(
        &self,
        root: &Path,
        target: &str,
        key: &VerdictKey,
        whole: Option<&Whole>,
        baseline: Option<&mut Baseline>,
    ) -> Option<Changes> {
        let old = baseline?;
        let differs = key.parts.get(PART)? != &old.part;
        if !differs && !old.restricted {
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
            if old.restricted {
                changes.protected = old.count.abs_diff(now.len());
            }
        }
        differs.then_some(changes)
    }
}

impl Results {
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
        let restricted = count != 0
            && (previous.as_ref().is_some_and(|old| old.restricted)
                || (changed && note.state == super::VerdictState::Reused)
                || (previous.is_none() && self.folder.join(PRIVATE).try_exists().unwrap_or(true)));
        note.ignored_pass = Some(Baseline {
            origin: origin.to_owned(),
            part: part.clone(),
            count,
            restricted,
            public: previous.map(|old| old.public).unwrap_or_default(),
        });
        changed
    }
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

    /// With a rotated secret, compare only the public rows. A path that
    /// looks new may be an old secret. Never need a list of those paths.
    fn public_only(&mut self, rows: &[(&str, &[u8; 32])], now: &Entries, old: &mut Baseline) {
        let mut remaining = now.len();
        for &(name, digest) in rows {
            old.public.insert(name.to_owned());
            match now.get(name) {
                None => {
                    self.push(name, Change::Removed);
                }
                Some(current) => {
                    remaining -= 1;
                    if current != digest {
                        self.push(name, Change::Changed);
                    }
                }
            }
        }
        if !self.partial {
            self.count_hidden(old.count - rows.len(), remaining);
        }
    }

    // A count change proves at least that many differences. An unchanged
    // count and a different map prove one if every public entry matched.
    fn count_hidden(&mut self, before: usize, after: usize) {
        self.protected = before.abs_diff(after);
        if self.paths.is_empty() && self.protected == 0 {
            self.protected = 1;
        }
        self.partial |= before > 0 && after > 0;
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
            let change = match now.next_if(|(name, _)| name.as_str() == path) {
                Some((_, current)) if digest == current => continue,
                Some(_) => Change::Changed,
                None => Change::Removed,
            };
            if !self.push(path, change) {
                return;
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
