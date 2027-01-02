//! The latest cache decision in a checkout. A note cannot authorize reuse.

pub mod changes;
#[cfg(test)]
mod changes_tests;
pub mod compiled;
pub mod counted;
mod folders;
pub mod ignored;
pub mod not_green;
mod told;

pub use folders::ChangedFolders;
pub use told::Told;

use super::facts::{self, TOOLCHAIN};
use super::verdict::CHOSEN;
use super::{Results, VerdictKey, feed, read, write_ordinary};
use crate::Unkeyable;
use crate::graph::NAMED;
use fastgate_base::hex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct VerdictNote {
    pub state: VerdictState,
    pub why: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    #[serde(flatten)]
    pub details: changes::Changes,
    /// Last decision's digests for comparison with the graph, never a reuse condition.
    #[serde(skip)]
    pub previous: Option<std::sync::Arc<BTreeMap<String, String>>>,
    #[serde(default, skip_serializing_if = "ChangedEnvironment::is_unchanged")]
    pub changed_environment: ChangedEnvironment,
    /// Which folders of `PATH` changed, when that variable did.
    #[serde(default, skip_serializing_if = "ChangedFolders::is_empty")]
    pub changed_search_path: ChangedFolders,
    /// The other worktree whose last decision the lists above compare with, when this checkout
    /// had none on record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compared_with: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_ignored: Option<ignored::Changes>,
    /// Private bookkeeping for the next lookup. Never part of a report or receipt.
    #[serde(skip)]
    pub ignored_pass: Option<ignored::Baseline>,
    /// What the last run that ended in this checkout noted of its end, when nothing that counts
    /// changed since. Private bookkeeping too.
    #[serde(skip)]
    pub last_why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Checks that contributed other packages to the Rust build that made this pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub built_with: Vec<String>,
    /// The first ignored folders and files that are not in the key, for a target keyed by the
    /// whole checkout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unwatched: Vec<String>,
    /// Protected entries omitted from the bounded list above.
    #[serde(default, skip_serializing_if = "ignored::zero")]
    pub protected_unwatched: usize,
    /// Compact record of recipe output changes vs opened files when a recipe changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_cause: Option<fastgate_base::rerun_cause::RerunCause>,
    /// What happened to per-program passes in this run, for `fastgate why`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<String>,
    /// For a later look at the runs. A report shows it as the target's `proof`, and no note keeps
    /// it.
    #[serde(skip)]
    pub told: Told,
}

/// Which environment variables differed when `changed` includes `"environment"`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ChangedEnvironment {
    /// The environment part did not change; omitted when serialized.
    #[default]
    Unchanged,
    /// The variable names whose keyed hashes differed, sorted.
    Names(Vec<String>),
    /// The environment part changed, but no name with another hash is on record.
    Unknown,
}

impl ChangedEnvironment {
    pub fn is_unchanged(&self) -> bool {
        matches!(self, Self::Unchanged)
    }

    fn names(&self, variable: &str) -> bool {
        matches!(self, Self::Names(names) if names.iter().any(|name| name == variable))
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

/// The key parts that changed since an earlier cache decision of the target.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VerdictDiff {
    pub parts: Vec<String>,
    pub previous: Option<std::sync::Arc<BTreeMap<String, String>>>,
    pub environment: ChangedEnvironment,
    pub search_path: ChangedFolders,
    pub ignored_pass: Option<ignored::Baseline>,
    /// The reason that the earlier decision gave.
    pub why: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictState {
    #[default]
    Fresh,
    Reused,
    Sampled,
}

#[derive(Default, Deserialize, Serialize)]
struct Retained {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ignored_pass: Option<ignored::Baseline>,
    note: VerdictNote,
    parts: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<BTreeMap<String, String>>,
    /// The folders of the search path, so the next note can name those that are gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    search: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    facts: Option<BTreeMap<String, String>>,
}

impl Retained {
    fn changes(self, keys: &[&VerdictKey]) -> VerdictDiff {
        let nearest = self.parts.as_ref().and_then(|previous| {
            let each = keys
                .iter()
                .map(|key| (differing(&key.parts, previous), key));
            each.min_by_key(|(parts, _)| parts.len())
        });
        let Some((mut parts, key)) = nearest else {
            return VerdictDiff {
                ignored_pass: self.ignored_pass,
                why: self.note.why,
                ..Default::default()
            };
        };
        if let Some(previous) = &self.parts {
            refine_toolchain(&mut parts, previous, self.facts.as_ref(), key);
        }
        let environment = if parts.iter().any(|part| part == "environment") {
            let names = self
                .environment
                .map(|was| differing(&key.environment, &was));
            let names = names.filter(|names| !names.is_empty());
            names.map_or(ChangedEnvironment::Unknown, ChangedEnvironment::Names)
        } else {
            ChangedEnvironment::Unchanged
        };
        // A note of an older version has no folders, and neither has a check without a search path.
        let search_path = match environment.names("PATH") && !self.search.is_empty() {
            true if !key.search.is_empty() => ChangedFolders::between(&self.search, &key.search),
            _ => ChangedFolders::default(),
        };
        VerdictDiff {
            previous: parts
                .iter()
                .any(|s| matches!(s.as_str(), "files" | "tools"))
                .then(|| self.parts.map(std::sync::Arc::new))
                .flatten(),
            parts: shown(parts),
            environment,
            search_path,
            ignored_pass: self.ignored_pass,
            why: self.note.why,
        }
    }
}

/// A note without details has only the combined digest. Name an added group only if the
/// remaining toolchain matches that digest. Older notes can otherwise say only "toolchain".
fn refine_toolchain(
    parts: &mut Vec<String>,
    previous: &BTreeMap<String, String>,
    was_facts: Option<&BTreeMap<String, String>>,
    key: &VerdictKey,
) {
    let Some(pos) = parts.iter().position(|part| part == TOOLCHAIN) else {
        return;
    };
    let moved = match was_facts {
        Some(was) if !key.facts.is_empty() => differing(&key.facts, was),
        Some(was) => {
            let mut now = BTreeMap::new();
            if let Some(tc) = key.parts.get(TOOLCHAIN) {
                now.insert(TOOLCHAIN.to_owned(), tc.clone());
            }
            differing(&now, was)
        }
        None if previous.get(TOOLCHAIN) == key.facts.get(TOOLCHAIN) => key
            .facts
            .keys()
            .filter(|name| name.as_str() != TOOLCHAIN)
            .cloned()
            .collect(),
        None => return,
    };
    if !moved.is_empty() {
        parts.remove(pos);
        parts.extend(moved.iter().map(|name| facts::word(name).into_owned()));
    }
}

/// The words for the parts that changed. Whether a file counts by a command's words or by its
/// boundary is nothing that a person did, so both are `files`.
fn shown(parts: Vec<String>) -> Vec<String> {
    let word = |part: String| match part.as_str() {
        NAMED => "files".to_owned(),
        _ => part,
    };
    let words: BTreeSet<String> = parts.into_iter().map(word).collect();
    words.into_iter().collect()
}

/// The names that `now` and `was` hold different values for, or that only one of them holds, sorted.
/// Another filter is another question and no change of the target.
fn differing(now: &BTreeMap<String, String>, was: &BTreeMap<String, String>) -> Vec<String> {
    let names: BTreeSet<_> = now.keys().chain(was.keys()).collect();
    let names = names.into_iter();
    names
        .filter(|name| now.get(*name) != was.get(*name) && *name != CHOSEN)
        .cloned()
        .collect()
}

impl Results {
    /// Read several targets from one already opened project, as a configuration check does.
    pub fn verdict_note(&self, root: &Path, target: &str) -> Option<VerdictNote> {
        let note = read::<Retained>(&self.note_path(root, target)).hint()?;
        Some(note.note)
    }

    /// Key parts seen in this checkout. These can narrow a lookup, never prove a pass on their own.
    pub fn previous_parts(&self, root: &Path, target: &str) -> Option<BTreeMap<String, String>> {
        read::<Retained>(&self.note_path(root, target))
            .hint()?
            .parts
    }

    /// Fact hashes by cause recorded on the previous decision in this checkout, if any.
    pub fn previous_facts(&self, root: &Path, target: &str) -> Option<BTreeMap<String, String>> {
        read::<Retained>(&self.note_path(root, target))
            .hint()?
            .facts
    }

    /// When the last decision on `target` in this checkout was written.
    pub fn decided_at(&self, root: &Path, target: &str) -> Option<SystemTime> {
        let note = self.note_path(root, target).symlink_metadata();
        note.ok()?.modified().ok()
    }

    /// What changed since the last decision on `target` in this checkout. `None` when no decision is
    /// on record. `keys` are those of the target's builds, which differ only in their action: the
    /// one nearest to that decision counts, so another build of the same target is no change.
    pub fn verdict_changes(
        &self,
        root: &Path,
        target: &str,
        keys: &[&VerdictKey],
    ) -> Option<VerdictDiff> {
        let retained = read::<Retained>(&self.note_path(root, target)).hint()?;
        Some(retained.changes(keys))
    }

    /// As [`Self::verdict_changes`] since the most recent decision in the checkouts `roots`, with
    /// the place of its checkout there. It looks at one name for each checkout and reads the newest
    /// note alone, or the next one when that holds no key.
    pub fn verdict_changes_elsewhere<'r>(
        &self,
        roots: impl Iterator<Item = &'r Path>,
        target: &str,
        keys: &[&VerdictKey],
    ) -> Option<(usize, VerdictDiff)> {
        let written = |(place, root)| {
            Some((
                self.decided_at(root, target)?,
                place,
                self.note_path(root, target),
            ))
        };
        let mut notes: Vec<_> = roots.enumerate().filter_map(written).collect();
        notes.sort_unstable();
        notes.into_iter().rev().find_map(|(_, place, path)| {
            let retained = read::<Retained>(&path)
                .hint()
                .filter(|note| note.parts.is_some())?;
            Some((place, retained.changes(keys)))
        })
    }

    pub fn keep_verdict_note(
        &self,
        root: &Path,
        target: &str,
        key: Option<VerdictKey>,
        note: VerdictNote,
    ) -> Result<(), Unkeyable> {
        let path = self.note_path(root, target);
        let (parts, environment, search, facts) = match key {
            Some(mut key) => {
                key.parts.remove(CHOSEN);
                let facts = (!key.facts.is_empty()).then_some(key.facts);
                (Some(key.parts), Some(key.environment), key.search, facts)
            }
            None => (None, None, Vec::new(), None),
        };
        // Another run can have stored a pass since this decision, so the name in the file stays.
        let _turn = self.turn(root).map_err(super::unavailable)?;
        let data = serde_json::to_vec(&Retained {
            ignored_pass: self.named(root, target),
            note,
            parts,
            environment,
            search,
            facts,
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
                    why: "first".into(),
                    changed: Vec::new(),
                    changed_ignored: None,
                    ignored_pass: None,
                    last_why: String::new(),
                    changed_environment: ChangedEnvironment::Unchanged,
                    changed_search_path: ChangedFolders::default(),
                    details: Default::default(),
                    previous: None,
                    compared_with: None,
                    origin: None,
                    unwatched: Vec::new(),
                    protected_unwatched: 0,
                    rerun_cause: None,
                    built_with: Vec::new(),
                    programs: Vec::new(),
                    told: Told::default(),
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
        let diff = store.verdict_changes(root, "t", &[&second]).unwrap();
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
    fn a_changed_environment_with_no_changed_name_has_unknown_names() {
        let Fixture { root, store, .. } = &Fixture::new();
        let root = root.path();
        let of_one = || key(store, root, &[("VAR", "one")]);
        let note = VerdictNote::default();
        store
            .keep_verdict_note(root, "t", Some(of_one()), note)
            .expect("keep note");

        let first = of_one();
        let mut second = of_one();
        second.parts.insert("environment".into(), "another".into());
        let diff = store.verdict_changes(root, "t", &[&second]).unwrap();
        assert_eq!(diff.parts, vec!["environment"]);
        assert_eq!(diff.environment, ChangedEnvironment::Unknown);
        assert_eq!(
            diff.environment.describe().as_deref(),
            Some("environment variables changed: unknown")
        );

        let same = store.verdict_changes(root, "t", &[&first]).unwrap();
        assert!(same.parts.is_empty());
        assert_eq!(same.environment, ChangedEnvironment::Unchanged);
    }

    #[test]
    fn changed_environment_round_trips_through_json() {
        let unchanged = VerdictNote {
            state: VerdictState::Reused,
            why: "hit".into(),
            changed: Vec::new(),
            changed_ignored: None,
            ignored_pass: None,
            last_why: String::new(),
            changed_environment: ChangedEnvironment::Unchanged,
            changed_search_path: ChangedFolders::default(),
            details: Default::default(),
            previous: None,
            compared_with: None,
            origin: Some("r1".into()),
            unwatched: Vec::new(),
            protected_unwatched: 0,
            rerun_cause: None,
            built_with: Vec::new(),
            programs: Vec::new(),
            told: Told::default(),
        };
        let doc = serde_json::to_value(&unchanged).unwrap();
        assert!(doc.get("changed_environment").is_none(), "{doc}");
        let parsed: VerdictNote = serde_json::from_value(doc).unwrap();
        assert_eq!(parsed.changed_environment, ChangedEnvironment::Unchanged);

        let unknown = VerdictNote {
            state: VerdictState::Fresh,
            why: "miss".into(),
            changed: vec!["environment".into()],
            changed_ignored: None,
            ignored_pass: None,
            last_why: String::new(),
            changed_environment: ChangedEnvironment::Unknown,
            changed_search_path: ChangedFolders::default(),
            details: Default::default(),
            previous: None,
            compared_with: None,
            origin: None,
            unwatched: Vec::new(),
            protected_unwatched: 0,
            rerun_cause: None,
            built_with: Vec::new(),
            programs: Vec::new(),
            told: Told::default(),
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
            changed_ignored: None,
            ignored_pass: None,
            last_why: String::new(),
            changed_environment: ChangedEnvironment::Names(vec!["FOO".into()]),
            changed_search_path: ChangedFolders::default(),
            details: Default::default(),
            previous: None,
            compared_with: None,
            origin: None,
            unwatched: Vec::new(),
            protected_unwatched: 0,
            rerun_cause: None,
            built_with: Vec::new(),
            programs: Vec::new(),
            told: Told::default(),
        };
        let doc = serde_json::to_value(&named).unwrap();
        assert_eq!(doc["changed_environment"], serde_json::json!(["FOO"]));
        let parsed: VerdictNote = serde_json::from_value(doc).unwrap();
        assert_eq!(
            parsed.changed_environment,
            ChangedEnvironment::Names(vec!["FOO".into()])
        );
    }

    #[test]
    fn recipe_fact_changes_name_the_recipe_without_changing_key_bytes() {
        let Fixture { root, store, .. } = &Fixture::new();
        let root = root.path();
        let scope = VerdictScope {
            root,
            common_git_dir: root,
            project_prefix: "",
        };
        let make_key = |facts: &[(&str, &str)]| {
            let owned: Vec<_> = facts
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            store.verdict_key(
                scope,
                "t",
                KeyedRun {
                    facts: &owned,
                    ..Default::default()
                },
            )
        };
        let first = make_key(&[("rustc", "1.80"), ("recipe copy", "digest-1")]);
        assert!(first.parts.contains_key("toolchain"));
        assert!(!first.parts.contains_key("recipe copy"));
        assert_eq!(
            first.facts.get("recipe copy"),
            Some(&store.fact_part_hex("digest-1"))
        );
        store
            .keep_verdict_note(root, "t", Some(first), VerdictNote::default())
            .expect("keep note");

        let only_recipe = make_key(&[("rustc", "1.80"), ("recipe copy", "digest-2")]);
        let diff = store.verdict_changes(root, "t", &[&only_recipe]).unwrap();
        assert_eq!(diff.parts, vec!["recipe copy"]);

        let both = make_key(&[("rustc", "1.81"), ("recipe copy", "digest-2")]);
        let diff = store.verdict_changes(root, "t", &[&both]).unwrap();
        assert_eq!(diff.parts, vec!["recipe copy", "toolchain"]);

        let only_tool = make_key(&[("rustc", "1.81"), ("recipe copy", "digest-1")]);
        let diff = store.verdict_changes(root, "t", &[&only_tool]).unwrap();
        assert_eq!(diff.parts, vec!["toolchain"]);

        let removed_recipe = make_key(&[("rustc", "1.80")]);
        let diff = store
            .verdict_changes(root, "t", &[&removed_recipe])
            .unwrap();
        assert_eq!(diff.parts, vec!["recipe copy"]);
    }
}
