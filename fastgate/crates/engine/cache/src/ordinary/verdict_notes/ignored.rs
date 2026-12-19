//! Optional evidence about the ignored inputs of a verified pass. It never decides reuse.

#[cfg(test)]
mod tests;
mod trace;

use super::{Results, VerdictKey, VerdictNote};
use crate::declared::Whole;
use fastgate_base::secret::MASK;
use fastgate_store::CaseKeys;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

type Entries = BTreeMap<String, [u8; 32]>;
const PART: &str = "ignored files";
const MAX_SHOWN: usize = 8;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Baseline {
    origin: String,
    part: String,
    empty: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Changes {
    pub origin: String,
    pub partial: bool,
    pub paths: Vec<Entry>,
    /// Keep a protected name private if it survives a rotation and is written again.
    #[serde(skip)]
    hidden: BTreeSet<String>,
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

    /// Only a new pass produces evidence. A hit can bind a reference even if
    /// pruning has removed the evidence, without refilling the trace budget.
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
        if baseline.empty {
            return;
        }
        let hide =
            |name: &str| self.private_name(name, sensitive(name), note.changed_ignored.as_ref());
        let _ = trace::write(
            &self.ignored_slot(root, target),
            &baseline.part,
            whole.ignored_files(),
            hide,
        );
    }

    fn private_name(
        &self,
        name: &str,
        sensitive: bool,
        earlier: Option<&Changes>,
    ) -> Option<String> {
        if sensitive || protected(name) {
            return Some(private_id(&self.keys, name));
        }
        let old = &earlier?.hidden;
        if old.is_empty() {
            return None;
        }
        let id = private_id(&self.keys, name);
        old.contains(&id).then_some(id)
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
        let current = whole?.ignored_files();
        let mut changes = Changes {
            origin: old.origin.clone(),
            partial: false,
            paths: Vec::new(),
            hidden: BTreeSet::new(),
        };
        if old.empty {
            changes.compare(&self.keys, &[], current.iter());
        } else if trace::compare(
            &self.keys,
            &self.ignored_slot(root, target),
            &old.part,
            current,
            &mut changes,
        )
        .is_none()
        {
            changes.partial = true;
        }
        Some(changes)
    }
}

impl VerdictNote {
    pub fn bind_ignored(&mut self, key: &VerdictKey, whole: Option<&Whole>, origin: &str) -> bool {
        let previous = self.ignored_pass.take();
        let Some((part, whole)) = key.parts.get(PART).zip(whole) else {
            return false;
        };
        self.ignored_pass = Some(Baseline {
            origin: origin.to_owned(),
            part: part.clone(),
            empty: whole.ignored_files().is_empty(),
        });
        previous.is_none_or(|old| old.part != *part)
    }
}

fn protected(name: &str) -> bool {
    fastgate_base::forbidden(Path::new(name))
        || !fastgate_base::path::checkout_label(name.trim_end_matches('/'))
}

// NUL cannot begin a checkout path. A home-keyed identifier lets the next
// lookup recognise an unchanged private name without retaining its spelling.
fn private_id(keys: &CaseKeys, name: &str) -> String {
    let digest = Sha256::new_with_prefix(b"ignored path\0")
        .chain_update(name)
        .finalize();
    format!(
        "\0{}",
        fastgate_base::hex::encode(keys.for_result(&digest.into()))
    )
}

impl Changes {
    /// Once the new trace is written the report needs only the display names.
    pub fn redact(&mut self, sensitive: impl Fn(&str) -> bool) {
        self.hidden.clear();
        for entry in &mut self.paths {
            if sensitive(&entry.path) {
                entry.path = MASK.to_owned();
            }
        }
    }

    /// A name that no longer matches a secret can still be private in the old
    /// pass. Only names absent from the visible rows need a keyed comparison.
    fn compare<'a>(
        &mut self,
        keys: &CaseKeys,
        old: &[(&str, &[u8; 32])],
        now: impl Iterator<Item = (&'a String, &'a [u8; 32])>,
    ) {
        let mut hidden = old
            .iter()
            .copied()
            .filter(|(p, _)| p.starts_with('\0'))
            .collect::<BTreeMap<_, _>>();
        let mut now = now.peekable();
        let mut addition = |changes: &mut Self, name: &str, digest: &[u8; 32]| {
            if !hidden.is_empty()
                && let Some(before) = hidden.remove(private_id(keys, name).as_str())
            {
                return before == digest || changes.push(MASK, Change::Changed);
            }
            changes.push(name, Change::Added)
        };
        for &(path, digest) in old.iter().filter(|(p, _)| !p.starts_with('\0')) {
            while let Some((name, d)) = now.next_if(|(name, _)| name.as_str() < path) {
                if !addition(self, name, d) {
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
        for (path, digest) in now {
            if !addition(self, path, digest) {
                return;
            }
        }
        for _ in hidden {
            if !self.push(MASK, Change::Removed) {
                return;
            }
        }
    }

    fn push(&mut self, path: &str, change: Change) -> bool {
        if self.paths.len() == MAX_SHOWN {
            self.partial = true;
            return false;
        }
        let path = if protected(path) || path.len() > 512 {
            MASK
        } else {
            path
        };
        self.paths.push(Entry {
            path: path.to_owned(),
            change,
        });
        true
    }
}
