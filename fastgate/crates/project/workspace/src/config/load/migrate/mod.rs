//! Per-file `[general] min-version` pre-check and old-to-new key normalization.
//!
//! Runs on each file's own tree before file-role checks and before per-layer validation, so an
//! old-style file and its new-style equivalent normalize to the same canonical keys while
//! preserving original locations and spellings for diagnostics and `config explain`.

mod renames;

use renames::Rename;
pub(crate) use renames::canonical_key;
pub(in crate::config) use renames::{EMPTY_TABLES, RENAMES};

use super::{Found, LayerKind};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Table, Value};
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeSet;

/// Checks `[general] min-version` against `current` before any other validation runs on
/// `fastgate.toml`.
pub(super) fn check_min_version(tree: &Node, current: Option<&str>) -> Option<Diagnostic> {
    let node = tree.at(&["general", "min-version"])?;
    let Value::String(req) = &node.value else {
        return None;
    };
    let req_ver = fastgate_base::version::parse_semver(req)?;
    let cur_str = current?;
    let cur_ver = fastgate_base::version::parse_semver(cur_str)?;
    if req_ver <= cur_ver {
        return None;
    }
    let diag = Diagnostic::error(
        &codes::config::MIN_VERSION,
        format!(
            "this project needs fastgate {req} or newer, and this is {cur_str}; run the newer version"
        ),
    );
    Some(node.source.place(diag, "general.min-version"))
}

/// Normalizes one standalone tree (used to verify migrated TOML matches original semantics).
/// Returns `(faults, warnings)`.
pub(in crate::config) fn normalize_standalone(
    tree: &mut Node,
    is_global: bool,
) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    let kind = if is_global {
        LayerKind::Global
    } else {
        LayerKind::Project
    };
    let mut found = Found::default();
    normalize_layer(tree, &kind, &mut found);
    (found.faults, found.warnings)
}

/// Normalizes `[testing]` and legacy keys in one file's tree, recording warnings (`FG2033`) and
/// collisions (`FG2034`).
pub(super) fn normalize_layer(tree: &mut Node, kind: &LayerKind, found: &mut Found) {
    let is_global = matches!(kind, LayerKind::Global | LayerKind::Reserve);
    normalize_testing_alias(tree, is_global, found);
    let mut touched_parents: BTreeSet<&'static [&'static str]> = BTreeSet::new();
    for rename in RENAMES {
        let applies = if is_global {
            rename.in_global
        } else {
            rename.in_project
        };
        if !applies {
            continue;
        }
        let Some(mut old_entry) = remove_entry(tree, rename.old) else {
            continue;
        };
        touched_parents.insert(&rename.old[..rename.old.len() - 1]);
        if let Some(new_entry) = get_entry(tree, rename.new) {
            handle_collision(rename, &old_entry, new_entry, is_global, found);
            continue;
        }
        let warning = Diagnostic::warning(
            &codes::config::DEPRECATED_KEY,
            format!("`{}` is now `{}`", rename.old_dotted, rename.new_dotted),
        );
        found
            .warnings
            .push(old_entry.key_source.place(warning, rename.old_dotted));
        old_entry.node.original_key = Some(rename.old_dotted.to_owned());
        insert_entry(tree, rename.new, old_entry);
    }
    for parent in touched_parents {
        prune_empty_table(tree, parent);
    }
    remove_empty_old_tables(tree, is_global, found);
}

fn remove_empty_old_tables(tree: &mut Node, is_global: bool, found: &mut Found) {
    for empty in EMPTY_TABLES {
        let applies = if is_global {
            empty.in_global
        } else {
            empty.in_project
        };
        if !applies {
            continue;
        }
        let is_empty = get_entry(tree, empty.path)
            .is_some_and(|e| matches!(&e.node.value, Value::Table(t) if t.entries.is_empty()));
        if !is_empty {
            continue;
        }
        let Some(removed) = remove_entry(tree, empty.path) else {
            continue;
        };
        let warning = Diagnostic::warning(
            &codes::config::DEPRECATED_KEY,
            format!("`[{}]` is now {}", empty.old_dotted, empty.replacement),
        );
        found
            .warnings
            .push(removed.key_source.place(warning, empty.old_dotted));
        if empty.path.len() > 1 {
            prune_empty_table(tree, &empty.path[..empty.path.len() - 1]);
        }
    }
}

fn normalize_testing_alias(tree: &mut Node, is_global: bool, found: &mut Found) {
    let Some(mut testing) = remove_entry(tree, &["testing"]) else {
        return;
    };
    if let Value::Table(table) = &mut testing.node.value {
        for (name, entry) in &mut table.entries {
            entry.node.original_key = Some(format!("testing.{name}"));
        }
    }
    if let Some(existing) = get_entry(tree, &["test"]) {
        if is_global {
            merge_global_testing(tree, testing, found);
        } else {
            let diag = duplicate_diag(
                "test",
                "testing",
                &testing.key_source,
                "test",
                &existing.key_source,
            );
            found.faults.push(diag);
        }
        return;
    }
    insert_entry(tree, &["test"], testing);
}

fn merge_global_testing(tree: &mut Node, testing: Entry, found: &mut Found) {
    let Value::Table(src) = testing.node.value else {
        return;
    };
    for (name, entry) in src.entries {
        let dotted = format!("test.{name}");
        let old_dotted = format!("testing.{name}");
        let path = ["test", name.as_str()];
        if let Some(existing) = get_entry(tree, &path) {
            if !values_equal(&entry.node.value, &existing.node.value, &dotted) {
                found.faults.push(duplicate_diag(
                    &dotted,
                    &old_dotted,
                    &entry.key_source,
                    &dotted,
                    &existing.key_source,
                ));
            }
        } else {
            insert_entry(tree, &path, entry);
        }
    }
}

fn handle_collision(rename: &Rename, old: &Entry, new: &Entry, is_global: bool, found: &mut Found) {
    if is_global && values_equal(&old.node.value, &new.node.value, rename.new_dotted) {
        return;
    }
    found.faults.push(duplicate_diag(
        rename.new_dotted,
        rename.old_dotted,
        &old.key_source,
        rename.new_dotted,
        &new.key_source,
    ));
}

fn duplicate_diag(
    canonical: &str,
    old_name: &str,
    old_source: &Source,
    new_name: &str,
    new_source: &Source,
) -> Diagnostic {
    let file = match new_source {
        Source::File { file, .. } => file.display().to_string(),
        other => other.to_string(),
    };
    let old_line = line_of(old_source);
    let new_line = line_of(new_source);
    let diag = Diagnostic::error(
        &codes::config::DUPLICATE_KEY,
        format!(
            "`{canonical}` is set twice in {file}: as `{old_name}` at {old_line} and as `{new_name}` at {new_line}; keep one"
        ),
    )
    .note(format!("also set as `{old_name}` at {old_source}"));
    new_source.place(diag, canonical)
}

fn line_of(source: &Source) -> String {
    match source {
        Source::File { line, .. } => format!("line {line}"),
        other => other.to_string(),
    }
}

fn values_equal(a: &Value, b: &Value, canonical_key: &str) -> bool {
    if canonical_key == "rust.test.profile.debug" {
        return normalize_debug(a) == normalize_debug(b);
    }
    if matches!(
        canonical_key,
        "test.budget" | "rust.test.budget" | "go.test.budget"
    ) && let (Value::String(sa), Value::String(sb)) = (a, b)
        && let (Ok(da), Ok(db)) = (
            fastgate_base::duration::parse(sa),
            fastgate_base::duration::parse(sb),
        )
    {
        return da == db;
    }
    if canonical_key == "ram.budget"
        && let (Value::String(sa), Value::String(sb)) = (a, b)
        && let (Ok(aa), Ok(ab)) = (
            fastgate_base::amount::parse(sa, fastgate_base::amount::Unit::Memory),
            fastgate_base::amount::parse(sb, fastgate_base::amount::Unit::Memory),
        )
    {
        return aa == ab;
    }
    a == b
}

fn normalize_debug(v: &Value) -> Value {
    match v {
        Value::Bool(false) => Value::Integer(0),
        Value::Bool(true) => Value::Integer(2),
        Value::String(s) if s == "none" => Value::Integer(0),
        Value::String(s) if s == "limited" => Value::Integer(1),
        Value::String(s) if s == "full" => Value::Integer(2),
        other => other.clone(),
    }
}

fn get_entry<'a>(tree: &'a Node, path: &[&str]) -> Option<&'a Entry> {
    let (last, parents) = path.split_last()?;
    let mut node = tree;
    for part in parents {
        node = node.table()?.get(part)?;
    }
    node.table()?.entries.get(*last)
}

fn remove_entry(tree: &mut Node, path: &[&str]) -> Option<Entry> {
    let (last, parents) = path.split_last()?;
    let mut node = tree;
    for part in parents {
        let Value::Table(table) = &mut node.value else {
            return None;
        };
        node = &mut table.entries.get_mut(*part)?.node;
    }
    let Value::Table(table) = &mut node.value else {
        return None;
    };
    table.entries.remove(*last)
}

fn insert_entry(tree: &mut Node, path: &[&str], entry: Entry) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut node = tree;
    for part in parents {
        let Value::Table(table) = &mut node.value else {
            return;
        };
        let next = table
            .entries
            .entry((*part).to_owned())
            .or_insert_with(|| Entry {
                key_source: entry.key_source.clone(),
                node: Node::new(Value::Table(Table::default()), entry.key_source.clone()),
            });
        node = &mut next.node;
    }
    if let Value::Table(table) = &mut node.value {
        table.entries.insert((*last).to_owned(), entry);
    }
}

fn prune_empty_table(tree: &mut Node, path: &[&str]) {
    if path.is_empty() {
        return;
    }
    let is_empty = get_entry(tree, path)
        .is_some_and(|e| matches!(&e.node.value, Value::Table(t) if t.entries.is_empty()));
    if is_empty {
        let _ = remove_entry(tree, path);
        prune_empty_table(tree, &path[..path.len() - 1]);
    }
}
