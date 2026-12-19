//! Optional evidence about the ignored inputs of a verified pass. It never decides reuse.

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
    empty: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Changes {
    pub origin: String,
    pub partial: bool,
    pub paths: Vec<Entry>,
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

    /// Record the same map whose digest went into this pass, even when the pass was
    /// first produced in another checkout. A repeat hit needs no trace I/O.
    pub fn keep_ignored(
        &self,
        root: &Path,
        target: &str,
        key: &VerdictKey,
        whole: Option<&Whole>,
        origin: &str,
        note: &mut VerdictNote,
    ) {
        let Some((part, whole)) = key.parts.get(PART).zip(whole) else {
            note.ignored_pass = None;
            return;
        };
        let files = whole.ignored_files();
        let same = note
            .ignored_pass
            .as_ref()
            .is_some_and(|old| old.part == *part);
        if !files.is_empty() && !same {
            let _ = trace::write(&self.ignored_slot(root, target), part, files);
        }
        note.ignored_pass = Some(Baseline {
            origin: origin.to_owned(),
            part: part.clone(),
            empty: files.is_empty(),
        });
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
        };
        if old.empty {
            changes.compare(&[], current.iter());
        } else if trace::compare(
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

impl Changes {
    /// Merge two sorted ranges. The old range proves both presence and absence here.
    fn compare<'a>(
        &mut self,
        old: &[(&str, &[u8; 32])],
        now: impl Iterator<Item = (&'a String, &'a [u8; 32])>,
    ) {
        let mut now = now.peekable();
        for &(path, digest) in old {
            while let Some((added, _)) = now.next_if(|(name, _)| name.as_str() < path) {
                if !self.push(added, Change::Added) {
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
        if self.paths.len() == MAX_SHOWN {
            self.partial = true;
            return false;
        }
        if path.len() > 512
            || fastgate_base::forbidden(Path::new(path))
            || !fastgate_base::path::checkout_label(path.trim_end_matches('/'))
        {
            self.partial = true;
            return true;
        }
        self.paths.push(Entry {
            path: path.to_owned(),
            change,
        });
        true
    }
}
