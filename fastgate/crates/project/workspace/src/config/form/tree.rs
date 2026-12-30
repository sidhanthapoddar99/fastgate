//! The files of one level as one tree: the keys of `fastgate.yaml` at the top, and each named file
//! under its folder and its name. Two levels then merge like any two trees.

use super::files::{Found, Kind, Shelf};
use crate::config::tree::{Entry, Node, Table, Value};
use fastgate_diag::{Diagnostic, codes};

/// The key of the list in `skip.yaml`.
pub(crate) const SKIP: &str = "skip";

/// Puts what one file holds at its place. A file that holds something else is a fault.
pub(crate) fn place(tree: &mut Node, file: &Found, mut held: Node) -> Result<(), Box<Diagnostic>> {
    let empty = held.is_empty_table();
    let is_list = matches!(held.value, Value::Array(_));
    let wrong = |what: &str| {
        let fault = Diagnostic::error(&codes::config::WRONG_TYPE, format!("expected {what}"));
        Err(held.source.place(fault, "").boxed())
    };
    match &file.kind {
        Kind::Skips if empty => Ok(()),
        Kind::Skips if !is_list => wrong("a list of tests, each with `case`, `reason` and `until`"),
        _ if is_list && file.kind != Kind::Skips => wrong("`key: value` lines, not a list"),
        Kind::Skips => {
            put(tree, &[SKIP], held);
            Ok(())
        }
        Kind::Named(shelf, name) => {
            if *shelf == Shelf::Rules {
                if file.local {
                    let why = "write project rules in the shared .fastgate/rules/ folder";
                    let fault = Diagnostic::error(&codes::config::NOT_IN_INCLUDE, why);
                    return Err(held.source.place(fault, "rules").boxed());
                }
                locate_names(&mut held);
            }
            put(tree, &[shelf.name(), name], held);
            Ok(())
        }
        Kind::Project => top(tree, held, file.local),
    }
}

/// The project's file gives the keys at the top, and none of the names that stand for a folder.
fn top(tree: &mut Node, held: Node, local: bool) -> Result<(), Box<Diagnostic>> {
    tree.source = held.source;
    let Value::Table(Table { entries }) = held.value else {
        return Ok(());
    };
    for (key, entry) in entries {
        if local && key == "secrets" {
            let why = "set `secrets` in the shared .fastgate/fastgate.yaml";
            let fault = Diagnostic::error(&codes::config::NOT_IN_INCLUDE, why);
            return Err(entry.key_source.place(fault, &key).boxed());
        }
        if let Some(why) = elsewhere(&key) {
            let fault = Diagnostic::error(
                &codes::config::UNKNOWN_KEY,
                format!("unknown key `{key}`; {why}"),
            );
            return Err(entry.key_source.place(fault, &key).boxed());
        }
        tree.put(&[&key], entry);
    }
    Ok(())
}

/// A rule points at its name even when its fields start on the next line.
fn locate_names(node: &mut Node) {
    if let Some(table) = node.table_mut() {
        for entry in table.entries.values_mut() {
            entry.node.source = entry.key_source.clone();
        }
    }
}

/// Where a key belongs that has a file of its own.
fn elsewhere(key: &str) -> Option<String> {
    if key == SKIP {
        return Some("the list of skipped tests is `.fastgate/skip.yaml`".into());
    }
    let shelf = Shelf::ALL.into_iter().find(|shelf| shelf.name() == key)?;
    Some(format!(
        "each has a file of its own, `.fastgate/{}/<name>.yaml`",
        shelf.name()
    ))
}

fn put(tree: &mut Node, path: &[&str], node: Node) {
    let entry = Entry {
        key_source: node.source.clone(),
        node,
    };
    tree.put(path, entry);
}
