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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunGraph(BTreeMap<String, Vec<Leaf>>);

impl Leaf {
    fn new<'a>(id: JobId, names: impl IntoIterator<Item = &'a String>) -> Self {
        let mut seen = BTreeSet::new();
        let prepares = names
            .into_iter()
            .filter(|name| seen.insert(*name))
            .cloned()
            .collect();
        Self { id, prepares }
    }
}

impl RunGraph {
    /// Project one selection from the loaded graph. The parent of parts is an aggregate.
    pub fn leaves(&self, target: &str) -> Option<&[Leaf]> {
        self.0.get(target).map(Vec::as_slice)
    }

    // Config validation has already rejected unknown steps and nested parts.
    pub(super) fn compile(runs: &BTreeMap<String, Run>) -> Self {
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
                        )
                    })
                    .collect(),
                _ => vec![Leaf::new(JobId::Target(name.clone()), &run.needs)],
            };
            graph.insert(name.clone(), leaves);
        }
        Self(graph)
    }
}
