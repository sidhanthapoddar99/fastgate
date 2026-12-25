//! The global config is shared by every fastgate version pinned on the machine, so a key a newer
//! version added must not break an older one. An unknown section or key there is a warning naming
//! it, and is left out before anything reads the file. A project file stays strict: it belongs to
//! one project, which pins one version.

use crate::config::build::check;
use crate::config::tree::{Node, Value, join_index, join_key};
use fastgate_diag::{Diagnostic, Severity, codes};

/// `tree` without the keys this version does not know, each reported in `warnings`.
pub(super) fn drop_unknown(tree: Node, warnings: &mut Vec<Diagnostic>) -> Node {
    let unknown = check::global_layer(&tree).into_iter();
    let unknown = unknown.filter(|d| d.code.id == codes::config::UNKNOWN_KEY.id);
    let unknown = unknown.collect();
    drop_keys(tree, "", unknown, warnings)
}

/// `tree`, whose own key is `parent`, without the key of each of `unknown`.
pub(super) fn drop_keys(
    mut tree: Node,
    parent: &str,
    unknown: Vec<Diagnostic>,
    warnings: &mut Vec<Diagnostic>,
) -> Node {
    for mut d in unknown {
        let key = d
            .location
            .as_ref()
            .and_then(|l| l.key.clone())
            .unwrap_or_default();
        if remove_under(&mut tree, parent, &key) {
            d.severity = Severity::Warning;
            d.cause = format!(
                "{}; this version of fastgate ignores it, because the global config is shared \
                 with every version on the machine",
                d.cause
            );
            warnings.push(d);
        }
    }
    tree
}

/// Removes the entry whose key path is `key`, as the checker names it; whether it was there.
/// `parent` is the key of `node`. Each path is built from the parser's own key segments with the checker's own join, and never
/// split back apart, so a quoted key such as `"new.key"` is one segment.
fn remove_under(node: &mut Node, parent: &str, key: &str) -> bool {
    let inside = |path: &str| {
        key.strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
    };
    match &mut node.value {
        Value::Table(t) => {
            let mut found = None;
            for (name, entry) in t.entries.iter_mut() {
                let path = join_key(parent, name);
                if path == key {
                    found = Some(name.clone());
                    break;
                }
                if inside(&path) && remove_under(&mut entry.node, &path, key) {
                    return true;
                }
            }
            found.is_some_and(|name| t.entries.remove(&name).is_some())
        }
        Value::Array(items) => items.iter_mut().enumerate().any(|(i, item)| {
            let path = join_index(parent, i);
            inside(&path) && remove_under(item, &path, key)
        }),
        _ => false,
    }
}
