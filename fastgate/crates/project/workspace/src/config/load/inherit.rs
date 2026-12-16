//! A target inherits the settings of its final boundary, after includes and overrides.
//! Expand the sourced tree before reading typed defaults, so an explicit empty list wins too.

use crate::config::tree::merge::{Policy, merge};
use crate::config::tree::{Node, Value, join_key};

pub(super) fn apply(tree: &mut Node) {
    let Some(mut targets) = tree.take(&["target"]) else {
        return;
    };
    if let Some(table) = targets.node.table_mut() {
        for entry in table.entries.values_mut() {
            if let Some(defaults) = settings(tree, &entry.node) {
                let explicit = std::mem::replace(&mut entry.node, defaults);
                merge(&mut entry.node, explicit, Policy::Over, &mut Vec::new());
            }
        }
    }
    tree.put(&["target"], targets);
}

/// Copy just the runner settings. Paths that establish ownership never become runner arguments.
fn settings(tree: &Node, target: &Node) -> Option<Node> {
    let Value::String(name) = &target.at(&["boundary"])?.value else {
        return None;
    };
    let boundary = tree.at(&["boundary", name])?.table()?;
    let key = join_key("boundary", name);
    let mut defaults = Node::empty_table();
    for (field, entry) in &boundary.entries {
        let output = match field.as_str() {
            "paths" | "uses" | "ignore" | "include" | "docs" => continue,
            "test-paths" => "paths",
            setting => setting,
        };
        let mut entry = entry.clone();
        entry.node.original_key = Some(join_key(&key, field));
        defaults.put(&[output], entry);
    }
    if defaults.is_empty_table() {
        return None;
    }
    defaults.source = target.source.clone();
    Some(defaults)
}
