//! The key that a person wrote, for a fault that names a key of the model.

use crate::config::tree::{Node, Value, join_index, join_key};
use fastgate_diag::Diagnostic;

/// `faults` of the model `tree`, each with the key that its file has.
pub(in crate::config::load) fn written(
    mut faults: Vec<Diagnostic>,
    tree: &Node,
) -> Vec<Diagnostic> {
    for at in faults
        .iter_mut()
        .filter_map(|fault| fault.location.as_mut())
    {
        let key = at.key.as_deref().and_then(|key| in_file(tree, "", key));
        if key.is_some() {
            at.key = key;
        }
    }
    faults
}

/// The file's word for `wanted`, below `node`, which stands at `at`. The nearest value with a word
/// of its own gives it, and what `wanted` has beyond that follows.
fn in_file(node: &Node, at: &str, wanted: &str) -> Option<String> {
    let rest = wanted.strip_prefix(at)?;
    if !(at.is_empty() || rest.is_empty() || rest.starts_with(['.', '['])) {
        return None;
    }
    let deeper = match &node.value {
        Value::Table(table) => table
            .entries
            .iter()
            .find_map(|(key, entry)| in_file(&entry.node, &join_key(at, key), wanted)),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(index, item)| in_file(item, &join_index(at, index), wanted)),
        _ => None,
    };
    deeper.or_else(|| Some(format!("{}{rest}", node.original_key.as_ref()?)))
}
