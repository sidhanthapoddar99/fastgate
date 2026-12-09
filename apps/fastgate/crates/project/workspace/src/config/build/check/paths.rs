//! Check each layer's path syntax. The effective layer later resolves the filesystem links.

use crate::config::load::path;
use crate::config::tree::{Node, Value, join_index, join_key};
use crate::select::{Pattern, matcher::PatternSet};
use fastgate_diag::{Diagnostic, codes};
use std::path::{Component, Path};

pub(super) fn check(tree: &Node, faults: &mut Vec<Diagnostic>) {
    for (group, fields) in [
        ("target", &["cwd", "manifest", "target-dir"][..]),
        ("external", &["root"][..]),
    ] {
        for (name, entry) in entries(tree, group) {
            for field in fields {
                if let Some(node) = entry.node.at(&[field]) {
                    check_value(
                        node,
                        &join_key(&join_key(group, name), field),
                        Kind::Literal,
                        faults,
                    );
                }
            }
        }
    }
    for (name, entry) in entries(tree, "step") {
        for field in ["inputs", "outputs"] {
            if let Some(node) = entry.node.at(&[field]) {
                list(
                    node,
                    &join_key(&join_key("step", name), field),
                    Kind::Step,
                    faults,
                );
            }
        }
    }
    if let Some(node) = tree.at(&["project", "include"]) {
        list(node, "project.include", Kind::Include, faults);
    }
    if let Some(node) = tree.at(&["cache", "exclude"]) {
        list(node, "cache.exclude", Kind::FolderName, faults);
    }
    if let Some(node) = tree.at(&["cache", "include-ignored"]) {
        include_ignored(node, "cache.include-ignored", faults);
    }
    for (name, entry) in entries(tree, "target") {
        if let Some(node) = entry.node.at(&["include-ignored"]) {
            let key = join_key(&join_key("target", name), "include-ignored");
            include_ignored(node, &key, faults);
        }
    }
}

fn include_ignored(node: &Node, key: &str, faults: &mut Vec<Diagnostic>) {
    let Value::Array(items) = &node.value else {
        return;
    };
    let patterns: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let Value::String(glob) = &item.value else {
                return None;
            };
            let key = join_index(key, item.local_index.unwrap_or(index));
            Some(Pattern {
                glob: glob.trim_end_matches('/').into(),
                source: item.source.location(&key)?,
            })
        })
        .collect();
    PatternSet::new(&patterns, key, faults);
}

fn entries<'a>(
    tree: &'a Node,
    group: &str,
) -> impl Iterator<Item = (&'a String, &'a crate::config::tree::Entry)> {
    tree.at(&[group])
        .and_then(Node::table)
        .into_iter()
        .flat_map(|table| &table.entries)
}

#[derive(Clone, Copy)]
enum Kind {
    Literal,
    Step,
    Include,
    FolderName,
}

fn list(node: &Node, key: &str, kind: Kind, faults: &mut Vec<Diagnostic>) {
    if let Value::Array(items) = &node.value {
        for (index, item) in items.iter().enumerate() {
            check_value(
                item,
                &join_index(key, item.local_index.unwrap_or(index)),
                kind,
                faults,
            );
        }
    }
}

fn check_value(node: &Node, key: &str, kind: Kind, faults: &mut Vec<Diagnostic>) {
    if let Value::String(text) = &node.value
        && let Err(why) = syntax(text, kind)
    {
        faults.push(
            node.source
                .place(Diagnostic::error(&codes::config::BAD_VALUE, why), key),
        );
    }
}

fn syntax(text: &str, kind: Kind) -> Result<(), String> {
    if matches!(kind, Kind::FolderName) {
        return if text.is_empty()
            || matches!(text, "." | "..")
            || text.contains(['/', '\\', '*', '?', '[', ']', '{', '}', '\0'])
        {
            Err("a cache exclusion must be one literal directory name".into())
        } else {
            Ok(())
        };
    }
    path::validate(text).map_err(str::to_owned)?;
    match kind {
        Kind::Literal => return Ok(()),
        Kind::Include
            if Path::new(text)
                .components()
                .any(|part| part == Component::ParentDir) =>
        {
            return Err(
                "an include with a parent component needs an explicit absolute folder".into(),
            );
        }
        _ => {}
    }
    let mut suffix = text
        .split('/')
        .skip_while(|part| !path::is_glob(part))
        .peekable();
    if suffix.peek().is_none() {
        return Ok(());
    }
    let suffix: Vec<_> = suffix.collect();
    if suffix.contains(&"..") {
        return Err("a file glob cannot cross a parent after a wildcard".into());
    }
    if matches!(kind, Kind::Step)
        && suffix
            .iter()
            .any(|part| part.contains("**") && *part != "**")
    {
        return Err("** must be a whole path component".into());
    }
    let pattern = suffix.join("/");
    globset::GlobBuilder::new(&pattern)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
        .map(|_| ())
        .map_err(|error| format!("`{text}` is not a valid path glob: {}", error.kind()))
}
