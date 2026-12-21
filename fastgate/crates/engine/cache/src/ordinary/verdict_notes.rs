//! The latest cache decision in a checkout. A note cannot authorize reuse.

pub mod compiled;
pub mod ignored;
pub mod learned;
mod preparation;

pub use preparation::{PreparationChange, PreparationOutcome, Unverified};

use super::{Results, VerdictKey, feed, read, write_ordinary};
use crate::Unkeyable;
use fastgate_base::hex;
use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VerdictNote {
    pub state: VerdictState,
    pub why: String,
    /// Informational only. A fresh run still decides the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    #[serde(default, skip_serializing_if = "ChangedEnvironment::is_unchanged")]
    pub changed_environment: ChangedEnvironment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_ignored: Option<ignored::Changes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation: Option<PreparationChange>,
    /// Private bookkeeping for the next lookup. Never part of a report or receipt.
    #[serde(skip)]
    pub ignored_pass: Option<ignored::Baseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The first ignored folders and files that are not in the key, for a target keyed by the
    /// whole checkout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unwatched: Vec<String>,
    /// Protected entries omitted from the bounded list above.
    #[serde(default, skip_serializing_if = "ignored::zero")]
    pub protected_unwatched: usize,
}

/// Which environment variables differed when `changed` includes `"environment"`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ChangedEnvironment {
    /// The environment part did not change; omitted when serialized.
    #[default]
    Unchanged,
    /// The variable names whose keyed hashes differed, sorted.
    Names(Vec<String>),
    /// The environment part changed, but the previous record had no per-name hashes.
    Unknown,
}

impl ChangedEnvironment {
    pub fn is_unchanged(&self) -> bool {
        matches!(self, Self::Unchanged)
    }

    pub fn describe(&self) -> Option<String> {
        match self {
            Self::Unchanged => None,
            Self::Names(names) => Some(format!(
                "environment variables changed: {}",
                names.join(", ")
            )),
            Self::Unknown => Some("environment variables changed: unknown".into()),
        }
    }
}

impl Serialize for ChangedEnvironment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Unchanged | Self::Unknown => serializer.serialize_none(),
            Self::Names(names) => names.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChangedEnvironment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Option::<Vec<String>>::deserialize(deserializer)? {
            Some(names) => Ok(Self::Names(names)),
            None => Ok(Self::Unknown),
        }
    }
}

/// The key parts that changed since the previous cache decision in this checkout.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VerdictDiff {
    pub parts: Vec<String>,
    pub environment: ChangedEnvironment,
    pub ignored_pass: Option<ignored::Baseline>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictState {
    Fresh,
    Reused,
    Sampled,
}

#[derive(Deserialize, Serialize)]
struct Retained {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ignored_pass: Option<ignored::Baseline>,
    note: VerdictNote,
    parts: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<BTreeMap<String, String>>,
}

impl Results {
    pub fn read_verdict_note(
        home: &Home,
        project: &ProjectId,
        root: &Path,
        target: &str,
    ) -> Option<VerdictNote> {
        let results = Self::open_read_only(home, project).ok()?;
        results.verdict_note(root, target)
    }

    /// Read several targets from one already opened project, as a configuration check does.
    pub fn verdict_note(&self, root: &Path, target: &str) -> Option<VerdictNote> {
        let note = read::<Retained>(&self.note_path(root, target))?;
        Some(note.note)
    }

    /// Key parts seen in this checkout. These can narrow a lookup, never prove a pass on their own.
    pub fn previous_parts(&self, root: &Path, target: &str) -> Option<BTreeMap<String, String>> {
        read::<Retained>(&self.note_path(root, target))?.parts
    }

    pub fn verdict_changes(&self, root: &Path, target: &str, key: &VerdictKey) -> VerdictDiff {
        let Some(retained) = read::<Retained>(&self.note_path(root, target)) else {
            return VerdictDiff::default();
        };
        let ignored_pass = retained.ignored_pass;
        let Some(previous) = retained.parts else {
            return VerdictDiff {
                ignored_pass,
                ..Default::default()
            };
        };
        let parts: Vec<String> = key
            .parts
            .keys()
            .chain(previous.keys())
            .filter(|name| key.parts.get(*name) != previous.get(*name))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let environment = if parts.iter().any(|part| part == "environment") {
            match retained.environment {
                Some(prev_env) => {
                    let names: Vec<String> = key
                        .environment
                        .keys()
                        .chain(prev_env.keys())
                        .filter(|name| key.environment.get(*name) != prev_env.get(*name))
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .cloned()
                        .collect();
                    if names.is_empty() {
                        ChangedEnvironment::Unknown
                    } else {
                        ChangedEnvironment::Names(names)
                    }
                }
                None => ChangedEnvironment::Unknown,
            }
        } else {
            ChangedEnvironment::Unchanged
        };
        VerdictDiff {
            parts,
            environment,
            ignored_pass,
        }
    }

    pub fn keep_verdict_note(
        &self,
        root: &Path,
        target: &str,
        key: Option<VerdictKey>,
        note: VerdictNote,
    ) -> Result<(), Unkeyable> {
        let path = self.note_path(root, target);
        let (parts, environment) = match key {
            Some(key) => (Some(key.parts), Some(key.environment)),
            None => (None, None),
        };
        // A decision with no key skipped lookup altogether. Preserve its last pass.
        let ignored_pass = if parts.is_none() {
            read::<Retained>(&path).and_then(|old| old.ignored_pass)
        } else {
            note.ignored_pass.clone()
        };
        let data = serde_json::to_vec(&Retained {
            ignored_pass,
            note,
            parts,
            environment,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ordinary::{KeyedRun, VerdictScope, tests::Fixture};
    use std::ffi::OsString;

    /// The key of one target in an environment of `pairs`.
    fn key(store: &Results, root: &Path, pairs: &[(&str, &str)]) -> VerdictKey {
        let environment: Vec<_> = pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        let scope = VerdictScope {
            root,
            common_git_dir: root,
            project_prefix: "",
        };
        let run = KeyedRun {
            environment: &environment,
            ..Default::default()
        };
        store.verdict_key(scope, "t", run)
    }

    #[test]
    fn verdict_changes_names_differing_environment_variables_without_storing_values() {
        let Fixture { root, store, .. } = &Fixture::new();
        let root = root.path();
        let first = key(
            store,
            root,
            &[
                ("KEEP", "same"),
                ("SECRET_TOKEN", "top-secret-one"),
                ("REMOVED", "gone"),
            ],
        );
        store
            .keep_verdict_note(
                root,
                "t",
                Some(first),
                VerdictNote {
                    state: VerdictState::Fresh,
                    code: None,
                    why: "first".into(),
                    changed: Vec::new(),
                    changed_ignored: None,
                    preparation: None,
                    ignored_pass: None,
                    changed_environment: ChangedEnvironment::Unchanged,
                    origin: None,
                    unwatched: Vec::new(),
                    protected_unwatched: 0,
                },
            )
            .expect("keep note");

        let raw = std::fs::read_to_string(store.note_path(root, "t")).expect("note bytes");
        assert!(!raw.contains("top-secret-one"), "secret leaked: {raw}");

        let second = key(
            store,
            root,
            &[
                ("KEEP", "same"),
                ("SECRET_TOKEN", "top-secret-two"),
                ("ADDED", "new"),
            ],
        );
        let diff = store.verdict_changes(root, "t", &second);
        assert_eq!(diff.parts, vec!["environment"]);
        assert_eq!(
            diff.environment,
            ChangedEnvironment::Names(vec![
                "ADDED".into(),
                "REMOVED".into(),
                "SECRET_TOKEN".into(),
            ])
        );
    }

    #[test]
    fn old_note_without_per_name_hashes_reports_unknown_environment_names() {
        let Fixture { root, store, .. } = &Fixture::new();
        let root = root.path();
        let first = key(store, root, &[("VAR", "one")]);
        // Write a legacy retained note with no `environment` field.
        let legacy = serde_json::json!({
            "note": { "state": "fresh", "why": "legacy" },
            "parts": first.parts,
        });
        write_ordinary(
            &store.note_path(root, "t"),
            &serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();

        let second = key(store, root, &[("VAR", "two")]);
        let diff = store.verdict_changes(root, "t", &second);
        assert_eq!(diff.parts, vec!["environment"]);
        assert_eq!(diff.environment, ChangedEnvironment::Unknown);
        assert_eq!(
            diff.environment.describe().as_deref(),
            Some("environment variables changed: unknown")
        );

        let same = store.verdict_changes(root, "t", &first);
        assert!(same.parts.is_empty());
        assert_eq!(same.environment, ChangedEnvironment::Unchanged);
    }

    #[test]
    fn changed_environment_round_trips_through_json() {
        let unchanged = VerdictNote {
            state: VerdictState::Reused,
            code: None,
            why: "hit".into(),
            changed: Vec::new(),
            changed_ignored: None,
            preparation: None,
            ignored_pass: None,
            changed_environment: ChangedEnvironment::Unchanged,
            origin: Some("r1".into()),
            unwatched: Vec::new(),
            protected_unwatched: 0,
        };
        let doc = serde_json::to_value(&unchanged).unwrap();
        assert!(doc.get("changed_environment").is_none(), "{doc}");
        let parsed: VerdictNote = serde_json::from_value(doc).unwrap();
        assert_eq!(parsed.changed_environment, ChangedEnvironment::Unchanged);

        let unknown = VerdictNote {
            state: VerdictState::Fresh,
            code: None,
            why: "miss".into(),
            changed: vec!["environment".into()],
            changed_ignored: None,
            preparation: None,
            ignored_pass: None,
            changed_environment: ChangedEnvironment::Unknown,
            origin: None,
            unwatched: Vec::new(),
            protected_unwatched: 0,
        };
        let doc = serde_json::to_value(&unknown).unwrap();
        assert_eq!(
            doc.get("changed_environment"),
            Some(&serde_json::Value::Null)
        );
        let parsed: VerdictNote = serde_json::from_value(doc).unwrap();
        assert_eq!(parsed.changed_environment, ChangedEnvironment::Unknown);

        let named = VerdictNote {
            state: VerdictState::Fresh,
            code: None,
            why: "miss".into(),
            changed: vec!["environment".into()],
            changed_ignored: None,
            preparation: None,
            ignored_pass: None,
            changed_environment: ChangedEnvironment::Names(vec!["FOO".into()]),
            origin: None,
            unwatched: Vec::new(),
            protected_unwatched: 0,
        };
        let doc = serde_json::to_value(&named).unwrap();
        assert_eq!(doc["changed_environment"], serde_json::json!(["FOO"]));
        let parsed: VerdictNote = serde_json::from_value(doc).unwrap();
        assert_eq!(
            parsed.changed_environment,
            ChangedEnvironment::Names(vec!["FOO".into()])
        );
    }
}
