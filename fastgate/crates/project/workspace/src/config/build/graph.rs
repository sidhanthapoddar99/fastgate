//! The jobs of each validated target, with the prepare steps each one needs.

use super::runs::{Run, RunKind};
use std::collections::{BTreeMap, BTreeSet};

/// Identity within a frozen invocation. A part keeps its parent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum JobId {
    Target(String),
    Part { parent: String, name: String },
}

impl JobId {
    /// The selected target, and its part when the job is one.
    pub fn names(&self) -> (&str, Option<&str>) {
        match self {
            Self::Target(name) => (name, None),
            Self::Part { parent, name } => (parent, Some(name)),
        }
    }

    /// The configured run this job executes: the part itself, or the whole target.
    pub fn run_name(&self) -> &str {
        let (target, part) = self.names();
        part.unwrap_or(target)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaf {
    pub id: JobId,
    pub prepares: Vec<String>,
    /// The runs that end before its tests start, when the invocation has them.
    pub after: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunGraph {
    leaves: BTreeMap<String, Vec<Leaf>>,
    /// The runs that a step runs before in some job: one they need, or one the `parts` target
    /// running them needs.
    stepped: BTreeSet<String>,
}

impl Leaf {
    fn new<'a>(
        id: JobId,
        names: impl IntoIterator<Item = &'a String>,
        after: &BTreeMap<String, Vec<String>>,
    ) -> Self {
        let mut seen = BTreeSet::new();
        let prepares = names
            .into_iter()
            .filter(|name| seen.insert(*name))
            .cloned()
            .collect();
        let after = after.get(id.run_name()).cloned().unwrap_or_default();
        Self {
            id,
            prepares,
            after,
        }
    }
}

impl RunGraph {
    /// Project one selection from the loaded graph. The parent of parts is an aggregate.
    pub fn leaves(&self, target: &str) -> Option<&[Leaf]> {
        self.leaves.get(target).map(Vec::as_slice)
    }

    /// The steps that `target` needs, for itself or for one of its parts, each once.
    pub fn steps(&self, target: &str) -> Vec<String> {
        let leaves = self.leaves.get(target).into_iter().flatten();
        let mut steps: Vec<String> = Vec::new();
        for step in leaves.flat_map(|leaf| &leaf.prepares) {
            if !steps.contains(step) {
                steps.push(step.clone());
            }
        }
        steps
    }

    /// Whether a step runs before the run `name` in some job, however the run is selected: one it
    /// needs, or one the `parts` target running it needs.
    pub fn a_step_runs_before(&self, name: &str) -> bool {
        self.stepped.contains(name)
    }

    /// Those of `jobs` that end before the tests of the job `id` start.
    pub fn earlier<'a>(&self, id: &JobId, jobs: &'a [JobId]) -> impl Iterator<Item = &'a JobId> {
        let leaves = self.leaves.get(id.names().0).into_iter().flatten();
        let own = leaves.filter(move |leaf| leaf.id == *id);
        let names: BTreeSet<&str> = own
            .flat_map(|leaf| &leaf.after)
            .map(String::as_str)
            .collect();
        let first = jobs.iter().filter(|job| names.contains(job.run_name()));
        first.collect::<Vec<_>>().into_iter()
    }

    /// `targets` in the order that they run one after another: each behind those it comes after,
    /// and otherwise as they were.
    pub fn in_turn(&self, targets: &[String]) -> Vec<String> {
        let leaves = |target: &str| self.leaves(target).unwrap_or_default();
        in_turn(targets.to_vec(), |one, other| {
            let after = |name: &str| {
                let mut own = leaves(one).iter().flat_map(|leaf| &leaf.after);
                own.any(|first| first == name)
            };
            leaves(other).iter().any(|leaf| after(leaf.id.run_name()))
        })
    }

    // Config validation has already rejected unknown steps and nested parts.
    pub(super) fn compile(
        runs: &BTreeMap<String, Run>,
        after: &BTreeMap<String, Vec<String>>,
    ) -> Self {
        let mut graph = BTreeMap::new();
        for (name, run) in runs {
            let leaves = match &run.kind {
                RunKind::Parts(parts) => parts
                    .iter()
                    .map(|part| {
                        Leaf::new(
                            JobId::Part {
                                parent: name.clone(),
                                name: part.clone(),
                            },
                            run.needs.iter().chain(&runs[part].needs),
                            after,
                        )
                    })
                    .collect(),
                _ => vec![Leaf::new(JobId::Target(name.clone()), &run.needs, after)],
            };
            graph.insert(name.clone(), leaves);
        }
        let stepped = graph
            .values()
            .flatten()
            .filter(|leaf| !leaf.prepares.is_empty())
            .map(|leaf| leaf.id.run_name().to_owned())
            .collect();
        Self {
            leaves: graph,
            stepped,
        }
    }
}

/// `left`, each behind all that it `waits` for, and otherwise in its order.
pub fn in_turn<T>(mut left: Vec<T>, waits: impl Fn(&T, &T) -> bool) -> Vec<T> {
    let mut order = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let free = |one: &T| !left.iter().any(|other| waits(one, other));
        let next = left.iter().position(free).unwrap_or_default();
        order.push(left.remove(next));
    }
    order
}
