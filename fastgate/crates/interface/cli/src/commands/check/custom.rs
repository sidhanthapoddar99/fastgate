//! Hints for `custom` checks: missing `reads` (so no pass is reused) and top-level boundary
//! `recipes` that reach only `test:` groups and not `custom` checks.

use fastgate_workspace::config::{
    Loaded,
    tree::{Node, Table, Value},
};
use std::collections::BTreeSet;

/// Hints about `custom` checks in `loaded`.
pub(super) fn hints(loaded: &Loaded) -> Vec<String> {
    let mut out = without_reads(loaded);
    out.extend(boundary_recipes(loaded));
    out
}

fn without_reads(loaded: &Loaded) -> Vec<String> {
    loaded
        .project
        .target
        .iter()
        .filter(|(_, target)| target.value.says_reads == Some(false))
        .map(|(name, _)| {
            format!(
                "the check `{name}` names no `reads`, so it never reuses a pass. Name what it \
                 reads outside its boundary in `reads` (or `reads: []` if it reads only its \
                 boundary), or set `reuse: false` if it should always run"
            )
        })
        .collect()
}

fn boundary_recipes(loaded: &Loaded) -> Vec<String> {
    let Some(boundaries) = loaded.written().at(&["boundaries"]).and_then(Node::table) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (boundary, entry) in &boundaries.entries {
        let top = strings(entry.node.at(&["recipes"]));
        if top.is_empty() {
            continue;
        }
        let Some(customs) = entry.node.at(&["custom"]).and_then(Node::table) else {
            continue;
        };
        if let Some(line) = boundary_hint(loaded, boundary, &top, customs) {
            out.push(line);
        }
    }
    out
}

fn boundary_hint(loaded: &Loaded, boundary: &str, top: &[&str], customs: &Table) -> Option<String> {
    let mut missed_recipes = BTreeSet::new();
    let mut missed_customs = Vec::new();
    for (name, entry) in &customs.entries {
        let full = format!("{boundary}.{name}");
        let own: BTreeSet<&str> = strings(entry.node.at(&["recipes"])).into_iter().collect();
        let blocks: BTreeSet<&str> = loaded
            .project
            .target
            .get(&full)
            .map(|t| t.value.recipes.iter().map(|r| r.value.as_str()).collect())
            .unwrap_or_default();
        let mut any = false;
        for &recipe in top {
            if !reaches(loaded, recipe, &own, &blocks) {
                missed_recipes.insert(recipe);
                any = true;
            }
        }
        if any {
            missed_customs.push(format!("`{full}`"));
        }
    }
    if missed_customs.is_empty() {
        return None;
    }
    let recipes: Vec<_> = missed_recipes
        .into_iter()
        .map(|r| format!("`{r}`"))
        .collect();
    Some(format!(
        "the boundary `{boundary}` sets `recipes` ({}) at the top, which reaches only its `test:` \
         groups and not {}. Add `recipes` inside a `custom` check if it needs the recipe too",
        recipes.join(", "),
        missed_customs.join(", "),
    ))
}

fn reaches(loaded: &Loaded, recipe: &str, own: &BTreeSet<&str>, blocks: &BTreeSet<&str>) -> bool {
    if own.contains(recipe) || blocks.contains(recipe) {
        return true;
    }
    let prefix = format!("{recipe}.");
    let mut matching = loaded
        .config
        .recipes
        .blocks
        .keys()
        .filter(|name| name.starts_with(&prefix))
        .peekable();
    matching.peek().is_some() && matching.all(|name| blocks.contains(name.as_str()))
}

fn strings(node: Option<&Node>) -> Vec<&str> {
    let Some(node) = node else {
        return Vec::new();
    };
    match &node.value {
        Value::String(s) => vec![s.as_str()],
        Value::Array(items) => items.iter().filter_map(Node::text).collect(),
        _ => Vec::new(),
    }
}
