//! Check each layer's path syntax. The effective layer later resolves the filesystem links.

use crate::config::CacheSection;
use crate::config::load::path;
use crate::config::tree::{Node, Value, join_index, join_key};
use crate::select::{Pattern, matcher::PatternSet};
use fastgate_diag::{Diagnostic, codes};
use std::path::{Component, Path};

pub(super) fn check(tree: &Node, faults: &mut Vec<Diagnostic>) {
    boundary_paths(tree, faults);
    locations(tree, faults);
    ignored(tree, faults);
    rewrites(tree, faults);
}

/// A target or its boundary names the files it writes again, each by its path or by a glob.
fn rewrites(tree: &Node, faults: &mut Vec<Diagnostic>) {
    for group in ["target", "boundary"] {
        for (name, entry) in entries(tree, group) {
            if let Some(node) = entry.node.at(&["rewrites"]) {
                let key = join_key(&join_key(group, name), "rewrites");
                list(node, &key, Kind::Written, faults);
            }
        }
    }
}

fn boundary_paths(tree: &Node, faults: &mut Vec<Diagnostic>) {
    for key in ["include", "ignore"] {
        if let Some(node) = tree.at(&[key]) {
            if key == "include" {
                no_taking_back(node, key, faults);
            }
            list(node, key, Kind::Glob, faults);
        }
    }
    for (name, entry) in entries(tree, "boundary") {
        let section = join_key("boundary", name);
        for field in ["paths", "include", "ignore"] {
            let Some(node) = entry.node.at(&[field]) else {
                continue;
            };
            let key = join_key(&section, field);
            if field == "paths" && matches!(&node.value, Value::Array(values) if values.is_empty())
            {
                let why = "a boundary requires at least one path";
                faults.push(
                    node.source
                        .place(Diagnostic::error(&codes::config::BOUNDARY_BAD, why), &key),
                );
            }
            taken_back_last(node, &key, faults);
            list(node, &key, Kind::Glob, faults);
        }
    }
}

/// The project's own `include` joins every boundary's list ahead of it, so a `!` entry there could
/// stand before a plain one; such an entry goes in a boundary's list. The lines of
/// `.fastgate/.fastignore` keep their order, so a `!` line may stand anywhere in them.
fn no_taking_back(node: &Node, key: &str, faults: &mut Vec<Diagnostic>) {
    each_glob(
        node,
        key,
        |item, at, glob| {
            glob.starts_with('!').then(|| {
                let why = "a `!` entry takes paths back only in a boundary's own list";
                item.source
                    .place(Diagnostic::error(&codes::config::BAD_VALUE, why), at)
            })
        },
        faults,
    );
}

/// A `!` entry takes back what the entries before it matched, and the lists keep no order, so
/// every `!` entry must come after the plain ones.
fn taken_back_last(node: &Node, key: &str, faults: &mut Vec<Diagnostic>) {
    let mut seen = false;
    each_glob(
        node,
        key,
        |item, at, glob| {
            let negated = glob.starts_with('!');
            seen |= negated;
            (seen && !negated).then(|| {
            let why = format!("`{glob}` comes after a `!` entry; write every `!` entry after the entries it takes back");
            item.source.place(Diagnostic::error(&codes::config::BAD_VALUE, why), at)
        })
        },
        faults,
    );
}

fn each_glob(
    node: &Node,
    key: &str,
    mut fault: impl FnMut(&Node, &str, &str) -> Option<Diagnostic>,
    faults: &mut Vec<Diagnostic>,
) {
    let Value::Array(items) = &node.value else {
        return;
    };
    for (index, item) in items.iter().enumerate() {
        if let Value::String(glob) = &item.value {
            let at = join_index(key, item.local_index.unwrap_or(index));
            faults.extend(fault(item, &at, glob));
        }
    }
}

fn locations(tree: &Node, faults: &mut Vec<Diagnostic>) {
    for (group, fields) in [
        ("target", &["cwd", "manifest", "target-dir"][..]),
        ("boundary", &["cwd", "manifest", "target-dir"][..]),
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
    if let Some(node) = tree.at(&["general", "include"]) {
        list(node, "general.include", Kind::Include, faults);
    }
}

fn ignored(tree: &Node, faults: &mut Vec<Diagnostic>) {
    if let Some(node) = tree.at(&["cache", "exclude"]) {
        list(node, "cache.exclude", Kind::FolderName, faults);
    }
    if let Some(node) = tree.at(&["cache", "include-ignored"]) {
        include_ignored(node, "cache.include-ignored", faults);
    }
    for group in ["target", "boundary"] {
        for (name, entry) in entries(tree, group) {
            if let Some(node) = entry.node.at(&["include-ignored"]) {
                let key = join_key(&join_key(group, name), "include-ignored");
                include_ignored(node, &key, faults);
            }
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
    Glob,
    Literal,
    Step,
    Include,
    FolderName,
    /// A file or a glob of files that a run writes, relative to the project root. A list of what
    /// a run writes takes nothing back, so it has no `!` entry.
    Written,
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
    if matches!(kind, Kind::Glob) {
        return plain_glob(text.strip_prefix('!').unwrap_or(text));
    }
    if matches!(kind, Kind::Written) {
        return written(text);
    }
    if matches!(kind, Kind::FolderName) {
        return if CacheSection::takes_exclusion(text) {
            Ok(())
        } else {
            Err("a cache exclusion must be one literal directory name".into())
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
    fastgate_base::glob::path(&pattern)
        .map(|_| ())
        .map_err(|error| format!("`{text}` is not a valid path glob: {}", error.kind()))
}

/// A glob relative to the project root, spelled the way a project-relative path from Git is.
fn plain_glob(text: &str) -> Result<(), String> {
    if text.contains(char::is_control)
        || text.contains("//")
        || text.ends_with('/')
        || text.as_bytes().get(1) == Some(&b':')
        || text.contains('\\')
    {
        return Err(format!(
            "use a plain project-relative glob with / separators for `{text}`"
        ));
    }
    crate::select::matcher::project_glob(text).map(drop)
}

/// A `rewrites` entry: a plain glob with no `!`, whose refusal says what the key takes.
fn written(text: &str) -> Result<(), String> {
    let why = match text.strip_prefix('!') {
        Some(_) => "a list of the files a run writes has no `!` entry".to_owned(),
        None => match plain_glob(text) {
            Ok(()) => return Ok(()),
            Err(why) => why,
        },
    };
    Err(format!(
        "a `rewrites` entry is a file or a glob relative to the project root, with / between \
         its folders and no `.`, `..`, `~`, drive or `!`: {why}"
    ))
}
