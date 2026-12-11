//! The latest cache decision in a checkout. A note cannot authorize reuse.

use super::{Results, VerdictKey, feed, read, write_ordinary};
use crate::Unkeyable;
use fastgate_base::hex;
use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Deserialize, Serialize)]
pub struct VerdictNote {
    pub state: VerdictState,
    pub why: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictState {
    Fresh,
    Reused,
    Sampled,
}

#[derive(Deserialize, Serialize)]
struct Retained {
    note: VerdictNote,
    parts: Option<BTreeMap<String, String>>,
}

impl Results {
    pub fn read_verdict_note(
        home: &Home,
        project: &ProjectId,
        root: &Path,
        target: &str,
    ) -> Option<VerdictNote> {
        let results = Self::open_read_only(home, project).ok()?;
        let note = read::<Retained>(&results.note_path(root, target))?;
        Some(note.note)
    }

    pub fn verdict_changes(&self, root: &Path, target: &str, key: &VerdictKey) -> Vec<String> {
        let Some(previous) =
            read::<Retained>(&self.note_path(root, target)).and_then(|note| note.parts)
        else {
            return Vec::new();
        };
        key.parts
            .keys()
            .chain(previous.keys())
            .filter(|name| key.parts.get(*name) != previous.get(*name))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect()
    }

    pub fn keep_verdict_note(
        &self,
        root: &Path,
        target: &str,
        key: Option<VerdictKey>,
        note: VerdictNote,
    ) -> Result<(), Unkeyable> {
        let path = self.note_path(root, target);
        let data = serde_json::to_vec(&Retained {
            note,
            parts: key.map(|key| key.parts),
        })
        .map_err(super::unavailable)?;
        write_ordinary(&path, &data).map_err(super::unavailable)
    }

    fn note_path(&self, root: &Path, target: &str) -> PathBuf {
        let mut hash = Sha256::new();
        feed(&mut hash, b"verdict note v1", target.as_bytes());
        let key = hex::encode(self.keys.for_result(&hash.finalize().into()));
        self.memo_path(root, &key)
    }
}
