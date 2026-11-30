//! The existing first-use order and selected readers of one shared staging directory.

use super::Work;
use fast_gate_config::{Config, JobId, RunKind};
use fast_gate_run::session::graph::Graph;
use std::collections::BTreeSet;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) steps: Vec<String>,
    pub(super) readers: BTreeSet<JobId>,
}

impl Plan {
    pub(super) fn select<H: Eq>(work: &Work<'_>, graph: &Graph<H>) -> Option<Self> {
        Self::from_selection(&work.loaded.config, &work.picked.targets, graph.nodes())
    }

    fn from_selection<'a>(
        config: &Config,
        targets: &[String],
        nodes: impl Iterator<Item = &'a JobId>,
    ) -> Option<Self> {
        let selected: BTreeSet<_> = nodes.filter(|id| !matches!(id, JobId::Step(_))).collect();
        let mut plan = Self {
            steps: Vec::new(),
            readers: BTreeSet::new(),
        };
        let mut seen = BTreeSet::new();
        for parent in targets {
            let run = &config.runs[parent];
            match &run.kind {
                RunKind::Parts(parts) => {
                    for name in parts {
                        let id = JobId::Part {
                            parent: parent.clone(),
                            name: name.clone(),
                        };
                        if selected.contains(&id) {
                            let needs = run.needs.iter().chain(&config.runs[name].needs);
                            insert(&mut plan, &mut seen, id, needs);
                        }
                    }
                }
                _ => {
                    let id = JobId::Target(parent.clone());
                    if selected.contains(&id) {
                        insert(&mut plan, &mut seen, id, run.needs.iter());
                    }
                }
            }
        }
        (!plan.steps.is_empty()).then_some(plan)
    }
}

fn insert<'a>(
    plan: &mut Plan,
    seen: &mut BTreeSet<&'a str>,
    id: JobId,
    needs: impl Iterator<Item = &'a String>,
) {
    let mut first = needs.peekable();
    if first.peek().is_some() {
        plan.readers.insert(id);
    }
    plan.steps
        .extend(first.filter(|step| seen.insert(step)).cloned());
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_config::{Find, LoadOptions};
    use fast_gate_run::CaseId;
    use fast_gate_run::contract::Filter;

    #[test]
    fn keeps_prepare_order_and_declares_only_the_selected_readers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("fast-gate.toml"),
            r#"
[target.bundle]
runner = 'parts'
parts = ['second', 'first']
needs = ['shared']
[target.first]
runner = 'command'
selection = 'opt-in'
command = ['true']
needs = ['shared', 'a']
[target.second]
runner = 'command'
selection = 'opt-in'
command = ['true']
needs = ['b']
[step.shared]
command = ['true']
[step.a]
command = ['true']
[step.b]
command = ['true']
"#,
        )
        .unwrap();
        let config =
            fast_gate_config::load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
                .unwrap()
                .config;
        let targets = ["bundle".to_owned()];
        let whole = Graph::<()>::select(&config.graph, &targets, None, true).unwrap();
        let plan = Plan::from_selection(&config, &targets, whole.nodes()).unwrap();
        assert_eq!(plan.steps, ["shared", "b", "a"]);
        assert_eq!(plan.readers.len(), 2);

        let filter = Filter::Case(CaseId("first::first".into()));
        let one = Graph::<()>::select(&config.graph, &targets, Some(&filter), true).unwrap();
        let plan = Plan::from_selection(&config, &targets, one.nodes()).unwrap();
        assert_eq!(plan.steps, ["shared", "a"]);
        assert_eq!(
            plan.readers.into_iter().collect::<Vec<_>>(),
            [JobId::Part {
                parent: "bundle".into(),
                name: "first".into()
            }]
        );
    }
}
