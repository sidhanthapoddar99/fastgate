//! `.fastgate/fastgate.yaml`: the settings of the whole project, and the language files that were
//! tables of `fastgate.toml`.

use super::draft::Draft;
use super::languages::Languages;
use super::note::NoteKind;
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Map, Yaml};

pub(super) const ORDER: [&str; 8] = [
    "min-version",
    "id",
    "checks",
    "gate",
    "merge",
    "vulnerabilities",
    "quiet",
    "strict",
];
const CHECKS: [&str; 10] = [
    "limit",
    "case-limit",
    "parallel",
    "fail-fast",
    "reuse",
    "wrap",
    "env",
    "variables",
    "data-names",
    "run",
];

pub(super) fn write(draft: &mut Draft<'_>, mut checks: Map, version: &str) -> Map {
    let mut map = Map::open();
    let mut comment = draft.comment(&["general"]);
    comment.join(draft.comment(&["general", "min-version"]));
    map.put_with("min-version", version, comment);
    draft.copy(&mut map, "id", &["general", "id"]);
    draft.copy(&mut checks, "fail-fast", &["test", "fail-fast"]);
    let mut variables = Map::lines();
    draft.copy(&mut variables, "mode", &["cache", "env-mode"]);
    draft.copy(&mut variables, "keep", &["cache", "pass-env"]);
    draft.copy(&mut variables, "remove", &["cache", "strip-session-env"]);
    checks.put_full("variables", variables);
    draft.copy(&mut checks, "data-names", &["cache", "data-names"]);
    for (key, path) in [
        ("case-limit", &["test", "budget"]),
        ("reuse", &["cache", "reuse"]),
        ("parallel", &["test", "parallel"]),
    ] {
        if let Some(value) = checks.get(key).cloned() {
            draft.put(&mut checks, key, value, path);
        }
    }
    checks.sort(&CHECKS);
    if !checks.is_empty() {
        let comment = draft.comment(&["test"]);
        map.put_with("checks", checks, comment);
    }
    let mut gate = Map::lines();
    draft.copy(&mut gate, "without", &["gate", "without"]);
    map.put_full("gate", gate);
    for key in ["merge", "vulnerabilities"] {
        if let Some(entry) = draft.entry(&[key]) {
            let Yaml::Map(mut section) = draft.value(&entry.node) else {
                continue;
            };
            section.shape = Map::lines().shape;
            let comment = draft.comments.take(&entry.key_source);
            let all = !section.is_empty();
            if all {
                map.put_with(key, section, comment);
            }
        }
    }
    let quiet = quiet(draft);
    draft.put(&mut map, "quiet", quiet, &["warnings"]);
    for field in &mut map.fields {
        if let Yaml::Map(section) = &mut field.value {
            section.shape = Map::open().shape;
        }
    }
    map.sort(&ORDER);
    gone(draft);
    map
}

/// The warnings that were switched off, one by one.
fn quiet(draft: &mut Draft<'_>) -> Vec<String> {
    let Some(table) = draft
        .old
        .tree
        .at(&["warnings"])
        .and_then(|node| node.table())
    else {
        return Vec::new();
    };
    let off =
        |entry: &crate::config::tree::Entry| entry.node.to_json() == serde_json::Value::Bool(false);
    let off = table.entries.iter().filter(|(_, entry)| off(entry));
    off.map(|(name, _)| name.clone()).collect()
}

/// The tables of the languages.
pub(super) fn languages(draft: &mut Draft<'_>, languages: &mut Languages) {
    let rust: [(&str, &[&str]); 2] = [
        ("share-builds", &["rust", "test", "share-builds"]),
        ("profile", &["rust", "test", "profile"]),
    ];
    for (key, path) in rust {
        if draft.old.sets(path) {
            draft.copy(languages.of(Language::Rust), key, path);
        }
    }
    clippy(draft, languages);
    let incremental = ["python", "typecheck", "mypy", "incremental"];
    if draft.old.sets(&incremental) {
        draft.copy(
            languages.of(Language::Python),
            "mypy-incremental",
            &incremental,
        );
    }
}

/// `all-targets` and `no-deps` stood at `[rust]`, and for lint and type check alone.
fn clippy(draft: &mut Draft<'_>, languages: &mut Languages) {
    for key in ["all-targets", "no-deps"] {
        let whole: &[&str] = &["rust", key];
        let lint: &[&str] = &["rust", "lint", key];
        let types: &[&str] = &["rust", "typecheck", key];
        let value = |path: &[&str]| {
            let node = draft.old.tree.at(path).or_else(|| draft.old.tree.at(whole));
            node.map(|node| node.to_json() == serde_json::Value::Bool(true))
        };
        let (of_lint, of_types) = (value(lint), value(types));
        let both = of_lint.unwrap_or(true) == of_types.unwrap_or(true);
        let used = if draft.old.sets(lint) { lint } else { whole };
        if both {
            if of_lint == Some(false) {
                draft.put(languages.of(Language::Rust), key, false, used);
            }
            continue;
        }
        for (kind, on, path) in [("lint", of_lint, lint), ("typecheck", of_types, types)] {
            if on == Some(false) {
                let file = languages.of(Language::Rust);
                if file.get(kind).is_none() {
                    file.put(kind, Map::lines());
                }
                if let Some(check) = file.map_mut(kind) {
                    draft.put(check, key, false, path);
                }
            }
        }
    }
}

/// Settings of the whole project that go, or that belong into the home file.
fn gone(draft: &mut Draft<'_>) {
    let home =
        "holds for a computer now, not for a project: write it into `~/.fastgate/fastgate.yaml`";
    let moved: [&[&str]; 3] = [&["general", "show-insights"], &["retention"], &["log"]];
    for path in moved {
        draft.note_at(NoteKind::ByHand, path, home);
    }
    let decides = "goes: fastgate decides it";
    let dropped: [(&[&str], &str); 9] = [
        (&["general", "tier"], "goes, because `limit` is enough"),
        (
            &["general", "include"],
            "goes: every file in `.fastgate/` is read, and what the included files said is in the new ones",
        ),
        (&["cache", "git-ignore"], "goes: it did nothing since 0.8.0"),
        (
            &["cache", "default-excludes"],
            "goes: it did nothing since 0.8.0",
        ),
        (&["rust", "test", "build-once"], decides),
        (&["rust", "test", "one-target"], decides),
        (&["beta"], "goes: it did nothing yet"),
        (
            &["group"],
            "goes: a boundary's name runs all of its checks, and nothing else used it",
        ),
        (
            &["config-dir"],
            "goes: set the variable `FASTGATE_CONFIG_DIR`",
        ),
    ];
    for (path, text) in dropped {
        draft.note_at(NoteKind::Dropped, path, text);
    }
    if let Some(table) = draft
        .old
        .tree
        .at(&["external"])
        .and_then(|node| node.table())
    {
        for name in table.entries.keys() {
            let text = "goes: its targets have `reuse: false` now, so they run every time";
            draft.note_at(NoteKind::Changed, &["external", name], text);
        }
    }
    let tools: [&[&str]; 9] = [
        &["lint", "parallel"],
        &["format", "parallel"],
        &["typecheck", "parallel"],
        &["rust", "lint", "parallel"],
        &["rust", "typecheck", "parallel"],
        &["typescript", "lint", "parallel"],
        &["typescript", "typecheck", "parallel"],
        &["python", "lint", "parallel"],
        &["python", "typecheck", "parallel"],
    ];
    for path in tools {
        draft.note_at(
            NoteKind::ByHand,
            path,
            "one value holds for all: `checks.parallel`",
        );
    }
    for file in &draft.old.outside {
        let text = format!(
            "`{}` lies outside the project, and what it said is in the project's own files now",
            file.display()
        );
        draft.notes.push(super::note::Note {
            kind: NoteKind::Changed,
            file: None,
            line: None,
            old: String::new(),
            text,
        });
    }
}
