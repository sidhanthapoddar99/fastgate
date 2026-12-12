//! Per-key file-role enforcement (`FG2018`).
//!
//! Sections like `[general]` and `[cache]` mix keys that only `fastgate.toml` may set with keys
//! that global, include, extra JSON, or local files may set. Each key carries its own allowed file
//! roles, enforced before lenient filtering and before merging.

use super::{Found, LOCAL_FILE, LayerKind, PROJECT_FILE};
use crate::config::keys::global::GLOBAL_KEYS;
use crate::config::keys::project::PROJECT_KEYS;
use crate::config::tree::{Entry, Node, Value};
use fastgate_diag::{Diagnostic, codes};

const GLOBAL_ONLY_SECTIONS: &[&str] = &["ram", "reserve", "retention", "db"];
const MAIN_ONLY_GENERAL_KEYS: &[&str] = &["min-version", "id", "include"];
const PROJECT_ONLY_RUST_KEYS: &[&[&str]] = &[
    &["rust", "all-targets"],
    &["rust", "no-deps"],
    &["rust", "lint", "all-targets"],
    &["rust", "lint", "no-deps"],
    &["rust", "typecheck", "all-targets"],
    &["rust", "typecheck", "no-deps"],
];

/// Refuses keys that `kind` is not allowed to set, removing them from `tree` and recording
/// `FG2018` faults in `found`.
pub(super) fn enforce(tree: &mut Node, kind: &LayerKind, what: &str, found: &mut Found) {
    match kind {
        LayerKind::Global | LayerKind::Reserve => enforce_global(tree, what, found),
        LayerKind::Project => enforce_project_main(tree, what, found),
        LayerKind::Include => enforce_include(tree, what, found),
        LayerKind::Extra => enforce_extra(tree, what, found),
        LayerKind::Local => enforce_local(tree, what, found),
        LayerKind::Env | LayerKind::Flags => {}
    }
}

fn enforce_global(tree: &mut Node, what: &str, found: &mut Found) {
    for key in PROJECT_KEYS.iter().filter(|k| !GLOBAL_KEYS.contains(k)) {
        refuse_top(tree, key, what, project_place(key), found);
    }
    refuse_top(tree, "project", what, PROJECT_FILE, found);
    for key in MAIN_ONLY_GENERAL_KEYS {
        refuse_path(tree, &["general", key], what, PROJECT_FILE, found);
    }
    refuse_project_only_rust(tree, what, found);
}

fn enforce_project_main(tree: &mut Node, what: &str, found: &mut Found) {
    for key in GLOBAL_ONLY_SECTIONS {
        refuse_top(tree, key, what, "the global fastgate.toml", found);
    }
}

fn enforce_include(tree: &mut Node, what: &str, found: &mut Found) {
    for key in GLOBAL_ONLY_SECTIONS {
        refuse_top(tree, key, what, "the global fastgate.toml", found);
    }
    refuse_top(tree, "project", what, PROJECT_FILE, found);
    refuse_top(
        tree,
        "share",
        what,
        &format!("{PROJECT_FILE} or {LOCAL_FILE}"),
        found,
    );
    refuse_top(
        tree,
        "config-dir",
        what,
        &format!("{PROJECT_FILE} or {LOCAL_FILE}"),
        found,
    );
    for key in MAIN_ONLY_GENERAL_KEYS {
        refuse_path(tree, &["general", key], what, PROJECT_FILE, found);
    }
}

fn enforce_extra(tree: &mut Node, what: &str, found: &mut Found) {
    enforce_include(tree, what, found);
    refuse_project_only_rust(tree, what, found);
}

fn enforce_local(tree: &mut Node, what: &str, found: &mut Found) {
    for key in GLOBAL_ONLY_SECTIONS {
        refuse_top(tree, key, what, "the global fastgate.toml", found);
    }
    refuse_top(tree, "project", what, PROJECT_FILE, found);
    for key in MAIN_ONLY_GENERAL_KEYS {
        refuse_path(tree, &["general", key], what, PROJECT_FILE, found);
    }
    refuse_project_only_rust(tree, what, found);
}

fn refuse_project_only_rust(tree: &mut Node, what: &str, found: &mut Found) {
    for path in PROJECT_ONLY_RUST_KEYS {
        refuse_path(tree, path, what, PROJECT_FILE, found);
    }
}

fn project_place(key: &str) -> &'static str {
    match key {
        "share" | "config-dir" => "fastgate.toml or fastgate.local.toml",
        _ => PROJECT_FILE,
    }
}

fn refuse_top(tree: &mut Node, key: &str, what: &str, place: &str, found: &mut Found) {
    if let Value::Table(t) = &mut tree.value
        && let Some(entry) = t.entries.remove(key)
    {
        push_refusal(key, entry, what, place, found);
    }
}

fn refuse_path(tree: &mut Node, path: &[&str], what: &str, place: &str, found: &mut Found) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut current = tree;
    for segment in parents {
        let Value::Table(table) = &mut current.value else {
            return;
        };
        let Some(entry) = table.entries.get_mut(*segment) else {
            return;
        };
        current = &mut entry.node;
    }
    let Value::Table(table) = &mut current.value else {
        return;
    };
    if let Some(entry) = table.entries.remove(*last) {
        let dotted = path.join(".");
        push_refusal(&dotted, entry, what, place, found);
    }
}

fn push_refusal(dotted: &str, entry: Entry, what: &str, place: &str, found: &mut Found) {
    let diag = Diagnostic::error(
        &codes::config::NOT_IN_INCLUDE,
        format!("`{dotted}` is set in {what}; set it in {place}"),
    );
    found.faults.push(entry.key_source.place(diag, dotted));
}
