//! Old-to-new key normalization.
//!
//! Runs on each file's own tree before file-role checks and before per-layer validation, so an
//! old-style file and its new-style equivalent normalize to the same canonical keys while
//! preserving original locations and spellings for diagnostics and `config explain`.

pub(in crate::config) mod numbers;
mod renames;
pub(in crate::config) mod share;

use renames::Rename;
pub(crate) use renames::canonical_key;
pub(in crate::config) use renames::{OLD_BUILDS_SWITCH, OLD_TABLES, RENAMES, older_names, parts};

use super::{Found, LayerKind};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeSet;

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
    if is_global {
        normalize_old_builds_switch(tree, found);
    }
    let mut touched_parents = BTreeSet::new();
    for rename in RENAMES.iter().filter(|r| r.applies(is_global)) {
        let (old, new) = (parts(rename.old), parts(rename.new));
        let Some(mut entry) = tree.take(&old) else {
            continue;
        };
        touched_parents.insert(old[..old.len() - 1].to_vec());
        if let Some(existing) = tree.entry(&new) {
            handle_collision(rename, &entry, existing, is_global, found);
            continue;
        }
        let what = format!("`{}` is now `{}`", rename.old, rename.new);
        found.deprecated(&entry.key_source, rename.old, what);
        entry.node.original_key = Some(rename.old.to_owned());
        tree.put(&new, entry);
    }
    for parent in touched_parents {
        prune_empty_tables(tree, &parent);
    }
    for table in OLD_TABLES.iter().filter(|t| t.applies(is_global)) {
        let path = parts(table.old);
        let Some(entry) = tree.entry(&path).filter(|e| e.node.is_empty_table()) else {
            continue;
        };
        let both = if table.old == "defaults" {
            "`[general]` and "
        } else {
            ""
        };
        let what = format!("`[{}]` is now {both}`[{}]`", table.old, table.new);
        found.deprecated(&entry.key_source, table.old, what);
        prune_empty_tables(tree, &path);
    }
    numbers::read(tree, kind, found);
    share::read(tree, kind, found);
}

/// Reads the old thread numbers of the command line's own layer. Its other keys take new names only.
pub(super) fn normalize_flags(tree: &mut Node, found: &mut Found) {
    numbers::read(tree, &LayerKind::Flags, found);
}

/// What the new key says in place of the old switch.
pub(in crate::config) enum Switched {
    /// Nothing: the switch asked for the default, or the new key stands beside it and agrees.
    Dropped,
    /// 0, the cleanup turned off.
    Off,
    /// The value as it stands, which is no switch's, so the new key's type check names it.
    Same,
}

/// How `tree` reads without [`OLD_BUILDS_SWITCH`], or the fault when both keys are set and
/// disagree. `None` when the old one is not set.
pub(in crate::config) fn switched(tree: &Node) -> Option<Result<Switched, Diagnostic>> {
    let (old, new) = OLD_BUILDS_SWITCH;
    let entry = tree.entry(&parts(old))?;
    let off = match entry.node.value {
        Value::Bool(cleans) => Some(!cleans),
        _ => None,
    };
    if let Some(existing) = tree.entry(&parts(new)) {
        let zero = matches!(existing.node.value, Value::Integer(0));
        let twice = || duplicate_diag(new, old, &entry.key_source, new, &existing.key_source);
        let agrees = off == Some(zero);
        return Some(agrees.then_some(Switched::Dropped).ok_or_else(twice));
    }
    Some(Ok(match off {
        Some(true) => Switched::Off,
        Some(false) => Switched::Dropped,
        None => Switched::Same,
    }))
}

fn normalize_old_builds_switch(tree: &mut Node, found: &mut Found) {
    let (old, new) = OLD_BUILDS_SWITCH;
    let Some(switched) = switched(tree) else {
        return;
    };
    let Some(mut entry) = tree.take(&parts(old)) else {
        return;
    };
    let what = format!("`{old}` is now `{new}`, where 0 turns the cleanup off");
    found.deprecated(&entry.key_source, old, what);
    match switched {
        Ok(Switched::Dropped) => return,
        Ok(Switched::Off) => entry.node.value = Value::Integer(0),
        Ok(Switched::Same) => {}
        Err(twice) => return found.faults.push(twice),
    }
    entry.node.original_key = Some(old.to_owned());
    tree.put(&parts(new), entry);
}

fn normalize_testing_alias(tree: &mut Node, is_global: bool, found: &mut Found) {
    let Some(mut testing) = tree.take(&["testing"]) else {
        return;
    };
    if let Value::Table(table) = &mut testing.node.value {
        for (name, entry) in &mut table.entries {
            entry.node.original_key = Some(format!("testing.{name}"));
        }
    }
    if let Some(existing) = tree.entry(&["test"]) {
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
    tree.put(&["test"], testing);
}

fn merge_global_testing(tree: &mut Node, testing: Entry, found: &mut Found) {
    let Value::Table(src) = testing.node.value else {
        return;
    };
    for (name, entry) in src.entries {
        let dotted = format!("test.{name}");
        let old_dotted = format!("testing.{name}");
        let path = ["test", name.as_str()];
        if let Some(existing) = tree.entry(&path) {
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
            tree.put(&path, entry);
        }
    }
}

fn handle_collision(rename: &Rename, old: &Entry, new: &Entry, is_global: bool, found: &mut Found) {
    if is_global && values_equal(&old.node.value, &new.node.value, rename.new) {
        return;
    }
    found.faults.push(duplicate_diag(
        rename.new,
        rename.old,
        &old.key_source,
        rename.new,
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

/// Takes out the table at `path` and then each table above it, while they are empty.
fn prune_empty_tables(tree: &mut Node, mut path: &[&str]) {
    while !path.is_empty() && tree.at(path).is_some_and(Node::is_empty_table) {
        tree.take(path);
        path = &path[..path.len() - 1];
    }
}
