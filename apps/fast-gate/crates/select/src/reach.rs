//! What one owner reaches: its `reaches` followed until nothing new is added, and the targets a
//! `selects` group picks directly, each with the shortest chain of steps that got there.

use crate::model::{DEFAULT_SET, GroupEdges, Model, SelectionKind};
use std::collections::{BTreeMap, VecDeque};

/// The names one owner reaches. A chain is every step after the owner, ending with the name
/// itself, so the owner's own chain is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// Targets, groups and `@default` reached through `reaches`, each followed further.
    pub followed: BTreeMap<String, Vec<String>>,
    /// Targets a `selects` group picked. They are not followed through their own `reaches`.
    pub direct: BTreeMap<String, Vec<String>>,
}

/// The default targets, in name order.
pub fn default_targets(model: &Model) -> impl Iterator<Item = &str> {
    model
        .targets
        .iter()
        .filter(|(_, t)| t.selection == SelectionKind::Default)
        .map(|(n, _)| n.as_str())
}

/// Breadth first from `owner`, so each chain is a shortest one.
pub fn reach(model: &Model, owner: &str) -> Reach {
    let mut out = Reach::default();
    out.followed.insert(owner.to_string(), Vec::new());
    let mut queue = VecDeque::from([owner.to_string()]);
    while let Some(name) = queue.pop_front() {
        let chain = out.followed[&name].clone();
        let step = |next: &str| {
            let mut c = chain.clone();
            c.push(next.to_string());
            c
        };
        let mut follow: Vec<String> = Vec::new();
        if name == DEFAULT_SET {
            follow.extend(default_targets(model).map(String::from));
        } else if let Some(target) = model.targets.get(&name) {
            follow.extend(target.reaches.iter().cloned());
        } else if let Some(group) = model.groups.get(&name) {
            match &group.edges {
                GroupEdges::Reaches(names) => follow.extend(names.iter().cloned()),
                GroupEdges::Selects(names) => {
                    for picked in selected_targets(model, names) {
                        out.direct
                            .entry(picked.to_string())
                            .or_insert_with(|| step(picked));
                    }
                }
            }
        }
        for next in follow {
            if !out.followed.contains_key(&next) {
                out.followed.insert(next.clone(), step(&next));
                queue.push_back(next);
            }
        }
    }
    out
}

/// The targets a `selects` list names: each target, and every default target for `@default`. A
/// group named there is selected directly too, and a group runs nothing, so it adds no target.
fn selected_targets<'a>(model: &'a Model, names: &'a [String]) -> Vec<&'a str> {
    let mut out = Vec::new();
    for name in names {
        if name == DEFAULT_SET {
            out.extend(default_targets(model));
        } else if model.targets.contains_key(name) {
            out.push(name.as_str());
        }
    }
    out
}
