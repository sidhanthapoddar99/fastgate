//! What one owner reaches: its `reaches` followed until nothing new is added, and the targets a
//! `selects` group picks directly, each with the shortest chain of steps that got there.

use crate::select::model::{DEFAULT_SET, GroupEdges, Model, Name, Rung, SelectionKind};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The names one owner reaches, each with the one name it was reached from. A chain is every step
/// after the owner, ending with the name itself, built only when a reason needs it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// Targets, groups and `@default` reached through `reaches`, or from a part to the target that
    /// runs it, each followed further, with the name each was first reached from; the owner has none.
    pub followed: BTreeMap<String, Option<String>>,
    /// Targets a `selects` group picked, or whose part it picked, with that group. They are not
    /// followed through their own `reaches`.
    pub direct: BTreeMap<String, String>,
    /// Groups and `@default` named by a `selects` list. Check units can follow these names.
    pub named: BTreeSet<String>,
}

impl Reach {
    pub(in crate::select) fn names(self) -> impl Iterator<Item = String> {
        self.followed
            .into_keys()
            .chain(self.direct.into_keys())
            .chain(self.named)
    }

    /// The steps from the owner to a followed name, ending with the name.
    pub fn chain(&self, name: &str) -> Vec<String> {
        let mut steps = Vec::new();
        let mut at = name;
        while let Some(Some(from)) = self.followed.get(at) {
            steps.push(at.to_string());
            at = from;
        }
        steps.reverse();
        steps
    }

    /// The steps from the owner to a target a `selects` group picked, ending with the target.
    pub fn direct_chain(&self, target: &str) -> Vec<String> {
        let mut steps = self
            .direct
            .get(target)
            .map(|g| self.chain(g))
            .unwrap_or_default();
        steps.push(target.to_string());
        steps
    }
}

/// The default test targets, in name order: what `@default` and the full run stand for. A check
/// unit is never reached; it follows what the test targets' changes reach.
pub fn default_targets(model: &Model) -> impl Iterator<Item = &str> {
    model
        .targets
        .iter()
        .filter(|(_, t)| t.selection == SelectionKind::Default && t.rung == Rung::Test)
        .map(|(n, _)| n.as_str())
}

/// Breadth first from `owner`, so the first name each is reached from gives a shortest chain.
pub fn reach(model: &Model, owner: &str) -> Reach {
    let mut out = Reach::default();
    out.followed.insert(owner.to_string(), None);
    let mut queue = VecDeque::from([owner.to_string()]);
    while let Some(name) = queue.pop_front() {
        let mut follow: Vec<String> = Vec::new();
        if name == DEFAULT_SET {
            follow.extend(default_targets(model).map(String::from));
        } else if let Some(target) = model.targets.get(&name) {
            follow.extend(target.reaches.iter().map(|n| n.name.clone()));
            follow.extend(model.run_as(&name).skip(1).map(String::from));
        } else if let Some(group) = model.groups.get(&name) {
            match &group.edges {
                GroupEdges::Reaches(names) => follow.extend(names.iter().map(|n| n.name.clone())),
                GroupEdges::Selects(names) => {
                    let groups = names
                        .iter()
                        .filter(|n| n.name == DEFAULT_SET || model.groups.contains_key(&n.name));
                    out.named.extend(groups.map(|n| n.name.clone()));
                    let picked = selected_targets(model, names).into_iter();
                    for picked in picked.flat_map(|name| model.run_as(name)) {
                        out.direct
                            .entry(picked.to_string())
                            .or_insert_with(|| name.clone());
                    }
                }
            }
        }
        for next in follow {
            if !out.followed.contains_key(&next) {
                out.followed.insert(next.clone(), Some(name.clone()));
                queue.push_back(next);
            }
        }
    }
    out
}

/// The targets a `selects` list names: each target, and every default target for `@default`. A
/// group named there is selected directly too, and a group runs nothing, so it adds no target.
fn selected_targets<'a>(model: &'a Model, names: &'a [Name]) -> Vec<&'a str> {
    let mut out = Vec::new();
    for Name { name, .. } in names {
        if name == DEFAULT_SET {
            out.extend(default_targets(model));
        } else if model.targets.contains_key(name) {
            out.push(name.as_str());
        }
    }
    out
}
