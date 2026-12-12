//! The latest cache decision in a checkout. A note cannot authorize reuse.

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

#[derive(Clone, Deserialize, Serialize)]
pub struct VerdictNote {
    pub state: VerdictState,
    pub why: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    #[serde(default, skip_serializing_if = "ChangedEnvironment::is_unchanged")]
    pub changed_environment: ChangedEnvironment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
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
        let note = read::<Retained>(&results.note_path(root, target))?;
        Some(note.note)
    }

    pub fn verdict_changes(&self, root: &Path, target: &str, key: &VerdictKey) -> VerdictDiff {
        let Some(retained) = read::<Retained>(&self.note_path(root, target)) else {
            return VerdictDiff::default();
        };
        let Some(previous) = retained.parts else {
            return VerdictDiff::default();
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
        VerdictDiff { parts, environment }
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
        let data = serde_json::to_vec(&Retained {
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
    use crate::ordinary::VerdictScope;
    use fastgate_store::{Home, ProjectId};
    use std::ffi::OsString;

    fn store() -> (tempfile::TempDir, Home, ProjectId, Results) {
        let dir = tempfile::tempdir().expect("temp");
        let located = fastgate_store::Located {
            path: dir.path().join("home"),
            source: fastgate_store::Source::Default,
        };
        let home = Home::open(&located).expect("home");
        let project = ProjectId::explicit("env-diff-fixture").expect("project");
        let store = Results::open_verdict(&home, &project).expect("store");
        (dir, home, project, store)
    }

    fn env_pairs(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    #[test]
    fn verdict_changes_names_differing_environment_variables_without_storing_values() {
        let (dir, _, _, store) = store();
        let root = dir.path();
        let scope = VerdictScope {
            root,
            common_git_dir: root,
            project_prefix: "",
        };
        let first = store.verdict_key(
            scope,
            "t",
            &[OsString::from("test")],
            &env_pairs(&[
                ("KEEP", "same"),
                ("SECRET_TOKEN", "top-secret-one"),
                ("REMOVED", "gone"),
            ]),
            &[],
            &[],
        );
        store
            .keep_verdict_note(
                root,
                "t",
                Some(first),
                VerdictNote {
                    state: VerdictState::Fresh,
                    why: "first".into(),
                    changed: Vec::new(),
                    changed_environment: ChangedEnvironment::Unchanged,
                    origin: None,
                },
            )
            .expect("keep note");

        let raw = std::fs::read_to_string(store.note_path(root, "t")).expect("note bytes");
        assert!(!raw.contains("top-secret-one"), "secret leaked: {raw}");

        let second = store.verdict_key(
            scope,
            "t",
            &[OsString::from("test")],
            &env_pairs(&[
                ("KEEP", "same"),
                ("SECRET_TOKEN", "top-secret-two"),
                ("ADDED", "new"),
            ]),
            &[],
            &[],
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
        let (dir, _, _, store) = store();
        let root = dir.path();
        let scope = VerdictScope {
            root,
            common_git_dir: root,
            project_prefix: "",
        };
        let first = store.verdict_key(
            scope,
            "t",
            &[OsString::from("test")],
            &env_pairs(&[("VAR", "one")]),
            &[],
            &[],
        );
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

        let second = store.verdict_key(
            scope,
            "t",
            &[OsString::from("test")],
            &env_pairs(&[("VAR", "two")]),
            &[],
            &[],
        );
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
            why: "hit".into(),
            changed: Vec::new(),
            changed_environment: ChangedEnvironment::Unchanged,
            origin: Some("r1".into()),
        };
        let doc = serde_json::to_value(&unchanged).unwrap();
        assert!(doc.get("changed_environment").is_none(), "{doc}");
        let parsed: VerdictNote = serde_json::from_value(doc).unwrap();
        assert_eq!(parsed.changed_environment, ChangedEnvironment::Unchanged);

        let unknown = VerdictNote {
            state: VerdictState::Fresh,
            why: "miss".into(),
            changed: vec!["environment".into()],
            changed_environment: ChangedEnvironment::Unknown,
            origin: None,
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
            why: "miss".into(),
            changed: vec!["environment".into()],
            changed_environment: ChangedEnvironment::Names(vec!["FOO".into()]),
            origin: None,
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
