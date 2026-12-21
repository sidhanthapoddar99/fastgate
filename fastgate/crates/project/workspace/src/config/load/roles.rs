//! Per-key file-role enforcement (`FG2018`).
//!
//! Sections like `[general]` and `[cache]` mix keys that only `fastgate.toml` may set with keys
//! that global, include, extra JSON, or local files may set. Each key carries its own allowed file
//! roles, enforced before lenient filtering and before merging.

use super::{FASTIGNORE, Found, LOCAL_FILE, LayerKind, PROJECT_FILE};
use crate::config::keys::global::{GLOBAL_KEYS, MACHINE_KEYS};
use crate::config::keys::project::PROJECT_KEYS;
use crate::config::tree::Node;
use fastgate_diag::{Diagnostic, codes};

/// Keys of the sections that project files do not share, beside [`MACHINE_KEYS`] of those they do.
const GLOBAL_ONLY_KEYS: &[&str] = &[
    "ram",
    "reserve",
    "retention.max-trace-bytes",
    "retention.clean-old-builds",
    "retention.old-builds-after-days",
    "retention.old-builds-keep",
    "retention.listed-runs",
    "vulnerabilities.enabled",
    "vulnerabilities.refresh-days",
    "vulnerabilities.npm-malware",
    "db",
    "resources",
];
const MAIN_ONLY_GENERAL_KEYS: &[&str] = &["general.min-version", "general.id", "general.include"];

/// The `[rust]` keys that decide which code is checked, so only the project's own files set them.
pub(in crate::config) const PROJECT_ONLY_RUST_KEYS: &[&str] = &[
    "rust.all-targets",
    "rust.no-deps",
    "rust.lint.all-targets",
    "rust.lint.no-deps",
    "rust.typecheck.all-targets",
    "rust.typecheck.no-deps",
];

/// The keys of `[vulnerabilities]` that say what a project's gate does.
const PROJECT_ONLY_VULNERABILITY_KEYS: &[&str] = &[
    "vulnerabilities.fail-on",
    "vulnerabilities.exclude",
    "vulnerabilities.development",
    "vulnerabilities.accept",
];

/// Refuses keys that `kind` is not allowed to set, removing them from `tree` and recording
/// `FG2018` faults in `found`.
pub(super) fn enforce(tree: &mut Node, kind: &LayerKind, what: &str, found: &mut Found) {
    refuse(
        tree,
        "resource",
        what,
        ".fastgate/resources/<name>.yaml",
        found,
    );
    if matches!(kind, LayerKind::Local | LayerKind::Extra) {
        reject_bindings(tree, found);
    }
    let shared = format!("{PROJECT_FILE} or {LOCAL_FILE}");
    let mut refuse = |dotted: &str, place: &str| refuse(tree, dotted, what, place, found);
    match kind {
        LayerKind::Env | LayerKind::Flags => return,
        LayerKind::Global | LayerKind::Reserve => {
            for key in PROJECT_KEYS.iter().filter(|k| !GLOBAL_KEYS.contains(k)) {
                let both = matches!(*key, "share" | "config-dir");
                refuse(key, if both { &shared } else { PROJECT_FILE });
            }
            for key in PROJECT_ONLY_VULNERABILITY_KEYS {
                refuse(key, PROJECT_FILE);
            }
        }
        _ => {
            for key in GLOBAL_ONLY_KEYS.iter().chain(MACHINE_KEYS) {
                refuse(key, "the global fastgate.toml");
            }
        }
    }
    if *kind == LayerKind::Project {
        return;
    }
    refuse("project", PROJECT_FILE);
    if matches!(kind, LayerKind::Include | LayerKind::Extra) {
        refuse("share", &shared);
        refuse("config-dir", &shared);
    }
    for key in MAIN_ONLY_GENERAL_KEYS {
        refuse(key, PROJECT_FILE);
    }
    if matches!(kind, LayerKind::Extra | LayerKind::Local) {
        refuse("ignore", FASTIGNORE);
        // One person's file must not let a finding through that everybody else's gate stops at.
        for key in PROJECT_ONLY_VULNERABILITY_KEYS {
            refuse(key, &format!("{PROJECT_FILE} or a file it includes"));
        }
        // A waiver lets a change pass unchecked, so it comes only from the files the project
        // commits, never from one person's file that a merge does not see.
        refuse(
            "gate.without-paths",
            &format!("{PROJECT_FILE} or a file it includes"),
        );
    }
    if *kind != LayerKind::Include {
        for key in PROJECT_ONLY_RUST_KEYS {
            refuse(key, PROJECT_FILE);
        }
    }
}

/// Why a file of `kind` may not hold the key at `path`, naming the file that may; `None` when it
/// may. It runs the same check a load runs, on a tree that holds the key alone, so the two cannot
/// disagree.
#[cfg(feature = "schema")]
pub(in crate::config) fn refusal(kind: &LayerKind, path: &[&str]) -> Option<String> {
    use crate::config::tree::source::Source;
    use crate::config::tree::{Entry, Value};
    let mut tree = Node::empty_table();
    let leaf = Node::new(Value::Bool(false), Source::Default);
    tree.put(
        path,
        Entry {
            key_source: Source::Default,
            node: leaf,
        },
    );
    let mut found = Found::default();
    enforce(&mut tree, kind, "this file", &mut found);
    found.faults.into_iter().next().map(|d| d.cause)
}

/// Refuses the keys that one file alone may set for a person, because the files of the project's
/// local folder have no order in which one could win.
pub(super) fn enforce_folder(tree: &mut Node, what: &str, found: &mut Found) {
    for key in ["share", "config-dir"] {
        refuse(tree, key, what, LOCAL_FILE, found);
    }
}

fn refuse(tree: &mut Node, dotted: &str, what: &str, place: &str, found: &mut Found) {
    let path: Vec<&str> = dotted.split('.').collect();
    if let Some(entry) = tree.take(&path) {
        let diag = Diagnostic::error(
            if dotted == "reserve" {
                &codes::config::BAD_SET
            } else {
                &codes::config::NOT_IN_INCLUDE
            },
            format!("`{dotted}` is set in {what}; set it in {place}"),
        );
        found.faults.push(entry.key_source.place(diag, dotted));
    }
}

fn reject_bindings(tree: &Node, found: &mut Found) {
    for section in ["target", "boundary"] {
        let Some(table) = tree.at(&[section]).and_then(Node::table) else {
            continue;
        };
        for (name, entry) in &table.entries {
            if let Some(node) = entry.node.at(&["resources"]) {
                let why = Diagnostic::error(
                    &codes::config::NOT_IN_INCLUDE,
                    "set resources in the boundary file, outside local overrides",
                );
                found.faults.push(
                    node.source
                        .place(why, &format!("{section}.{name}.resources")),
                );
            }
        }
    }
}
