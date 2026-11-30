//! Dependency edges from validated target and prepare declarations.

use super::runs::{Run, RunKind};
use std::collections::{BTreeMap, BTreeSet};

/// Identity within a frozen invocation. Prepare steps are shared, and a part keeps its parent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum JobId {
    Step(String),
    Prepare,
    Target(String),
    Part { parent: String, name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaf {
    pub id: JobId,
    pub needs: BTreeSet<JobId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunGraph(BTreeMap<String, Vec<Leaf>>);

impl RunGraph {
    /// Project one selection from the loaded graph. The parent of parts is an aggregate.
    pub fn leaves(&self, target: &str) -> Option<&[Leaf]> {
        self.0.get(target).map(Vec::as_slice)
    }

    // Config validation has already rejected unknown steps and nested parts. Prepare steps
    // have no dependencies of their own, so the remaining edges cannot form a cycle.
    pub(super) fn compile(runs: &BTreeMap<String, Run>) -> Self {
        let mut graph = BTreeMap::new();
        for (name, run) in runs {
            let leaves = match &run.kind {
                RunKind::Parts(parts) => parts
                    .iter()
                    .map(|part| Leaf {
                        id: JobId::Part {
                            parent: name.clone(),
                            name: part.clone(),
                        },
                        needs: preparation(run.needs.iter().chain(&runs[part].needs)),
                    })
                    .collect(),
                _ => vec![Leaf {
                    id: JobId::Target(name.clone()),
                    needs: preparation(&run.needs),
                }],
            };
            graph.insert(name.clone(), leaves);
        }
        Self(graph)
    }
}

fn preparation<'a>(names: impl IntoIterator<Item = &'a String>) -> BTreeSet<JobId> {
    names.into_iter().cloned().map(JobId::Step).collect()
}
