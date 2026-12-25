//! What a change in one boundary reaches: its test targets and the boundaries that use it, followed
//! until nothing new is added, each with the shortest chain of steps that got there.

use crate::select::model::{Model, Rung, SelectionKind};
use std::collections::{BTreeMap, VecDeque};

/// The names one boundary reaches, each with the one name it was reached from. A chain is every step
/// after the boundary, ending with the name itself, built only when a reason needs it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// Targets and boundaries, also a target that runs a reached one as a part, each with the name
    /// it was first reached from; the boundary itself has none.
    from: BTreeMap<String, Option<String>>,
}

impl Reach {
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.from.keys().map(String::as_str)
    }

    /// The steps from the boundary to a reached name, ending with the name.
    pub fn chain(&self, name: &str) -> Vec<String> {
        let mut steps = Vec::new();
        let mut at = name;
        while let Some(Some(from)) = self.from.get(at) {
            steps.push(at.to_string());
            at = from;
        }
        steps.reverse();
        steps
    }
}

/// The default test targets, in name order: what the full run stands for. A check unit is not among
/// them; it follows what the changes reach.
pub fn default_targets(model: &Model) -> impl Iterator<Item = &str> {
    model
        .targets
        .iter()
        .filter(|(_, t)| t.selection == SelectionKind::Default && t.rung == Rung::Test)
        .map(|(n, _)| n.as_str())
}

/// Breadth first from `boundary`, so the first name each is reached from gives a shortest chain.
pub fn reach(model: &Model, boundary: &str) -> Reach {
    let mut out = Reach::default();
    out.from.insert(boundary.to_string(), None);
    let mut queue = VecDeque::from([boundary.to_string()]);
    while let Some(name) = queue.pop_front() {
        let next: Vec<&str> = match model.boundaries.get(&name) {
            Some(at) => at.reaches.iter().map(|to| to.name.as_str()).collect(),
            None => model.run_as(&name).skip(1).collect(),
        };
        for next in next {
            if !out.from.contains_key(next) {
                out.from.insert(next.to_owned(), Some(name.clone()));
                queue.push_back(next.to_owned());
            }
        }
    }
    out
}
