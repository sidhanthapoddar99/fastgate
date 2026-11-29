//! The global config is shared by every fast-gate version pinned on the machine, so a key a newer
//! version added must not break an older one. An unknown section or key there is a warning naming
//! it, and is left out before anything reads the file. A project file stays strict: it belongs to
//! one project, which pins one version.

use crate::build::check;
use crate::tree::{Node, Value};
use fast_gate_diag::{Diagnostic, Severity, codes};

/// `tree` without the keys this version does not know, each reported in `warnings`.
pub(super) fn drop_unknown(mut tree: Node, warnings: &mut Vec<Diagnostic>) -> Node {
    for mut d in check::global_layer(&tree) {
        if d.code.id != codes::config::UNKNOWN_KEY.id {
            continue;
        }
        let key = d
            .location
            .as_ref()
            .and_then(|l| l.key.clone())
            .unwrap_or_default();
        if remove(&mut tree, &key) {
            d.severity = Severity::Warning;
            d.cause = format!(
                "{}; this version of fast-gate ignores it, because the global config is shared \
                 with every version on the machine",
                d.cause
            );
            warnings.push(d);
        }
    }
    tree
}

/// Removes the value at the dotted `key`; whether it was there.
fn remove(tree: &mut Node, key: &str) -> bool {
    let parts: Vec<&str> = key.split('.').collect();
    let Some((last, path)) = parts.split_last() else {
        return false;
    };
    let mut node = tree;
    for part in path {
        let Value::Table(t) = &mut node.value else {
            return false;
        };
        let Some(entry) = t.entries.get_mut(*part) else {
            return false;
        };
        node = &mut entry.node;
    }
    match &mut node.value {
        Value::Table(t) => t.entries.remove(*last).is_some(),
        _ => false,
    }
}
