//! A small builder for selection models, so each test states only the rules it is about.
#![allow(dead_code)]

use fastgate_diag::Location;
use fastgate_workspace::select::model::Group;
use fastgate_workspace::select::{
    Changes, Compiled, GroupEdges, Model, Name, Pattern, Plan, Rule, RuleAction, RuleOrigin, Rung,
    SelectionKind, Target,
};

/// Names as the loader gives them: each with its own place, `<key>[<index>]`.
pub(super) fn names(key: &str, names: &[&str]) -> Vec<Name> {
    names
        .iter()
        .enumerate()
        .map(|(i, n)| Name {
            name: (*n).into(),
            source: Location::file(".fastgate/fastgate.yaml").key(format!("{key}[{i}]")),
        })
        .collect()
}

pub(super) fn pat(glob: &str) -> Pattern {
    Pattern {
        glob: glob.into(),
        source: Location::file(".fastgate/fastgate.yaml"),
    }
}

#[derive(Default)]
pub(super) struct M(pub Model);

impl M {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn rule(mut self, globs: &[&str], except: &[&str], action: RuleAction) -> Self {
        let line = u32::try_from(self.0.rules.len()).unwrap_or(0) + 1;
        self.0.rules.push(Rule {
            paths: globs.iter().map(|g| pat(g)).collect(),
            except: except.iter().map(|g| pat(g)).collect(),
            action,
            origin: RuleOrigin::Explicit,
            source: Location::file(".fastgate/fastgate.yaml").at(line, 1),
        });
        self
    }

    pub(super) fn owner(self, globs: &[&str], owner: &str) -> Self {
        self.rule(globs, &[], RuleAction::Owner(owner.into()))
    }

    pub(super) fn owner_except(self, globs: &[&str], except: &[&str], owner: &str) -> Self {
        self.rule(globs, except, RuleAction::Owner(owner.into()))
    }

    pub(super) fn ignore(self, globs: &[&str], except: &[&str]) -> Self {
        self.rule(globs, except, RuleAction::Ignore)
    }

    pub(super) fn boundary(mut self, target: &str, globs: &[&str]) -> Self {
        self.0.rules.push(Rule {
            paths: globs.iter().map(|g| pat(g)).collect(),
            except: Vec::new(),
            action: RuleAction::Owner(target.into()),
            origin: RuleOrigin::Boundary {
                name: target.into(),
                ignore: vec![],
                include: vec![],
                docs: fastgate_workspace::config::keys::boundaries::Docs::Exclude,
            },
            source: Location::file(".fastgate/fastgate.yaml"),
        });
        self
    }

    pub(super) fn target(self, name: &str) -> Self {
        self.target_with(name, SelectionKind::Default, &[], &[], &[])
    }

    pub(super) fn target_with(
        mut self,
        name: &str,
        selection: SelectionKind,
        reaches: &[&str],
        reads: &[&str],
        covered_by: &[&str],
    ) -> Self {
        self.0.targets.insert(
            name.into(),
            Target {
                rung: Default::default(),
                selection,
                tier: Default::default(),
                reaches: names(&format!("target.{name}.reaches"), reaches),
                reads: reads.iter().map(|g| pat(g)).collect(),
                rewrites: Vec::new(),
                database: None,
                covered_by: names(&format!("target.{name}.covered-by"), covered_by),
                follows: Vec::new(),
                made_from: Vec::new(),
                description: None,
                source: Location::file(".fastgate/fastgate.yaml"),
            },
        );
        self
    }

    /// A check unit of `rung` that follows `follows`.
    pub(super) fn unit(
        mut self,
        name: &str,
        rung: Rung,
        selection: SelectionKind,
        follows: &[&str],
    ) -> Self {
        self = self.target_with(name, selection, &[], &[], &[]);
        if let Some(t) = self.0.targets.get_mut(name) {
            t.rung = rung;
            t.follows = names(&format!("target.{name}.follows"), follows);
        }
        self
    }

    /// The target `name`, which runs the opt-in targets `parts` in its place.
    pub(super) fn whole(mut self, name: &str, parts: &[&str]) -> Self {
        for part in parts {
            self = self.target_with(part, SelectionKind::OptIn, &[], &[], &[]);
        }
        let parts = parts.iter().map(|part| (*part).to_owned()).collect();
        self.0.parts.insert(name.into(), parts);
        self.target(name)
    }

    pub(super) fn reaching(self, name: &str, reaches: &[&str]) -> Self {
        self.target_with(name, SelectionKind::Default, reaches, &[], &[])
    }

    fn group(mut self, name: &str, edges: GroupEdges) -> Self {
        self.0.groups.insert(
            name.into(),
            Group {
                edges,
                description: None,
                source: Location::file(".fastgate/fastgate.yaml"),
            },
        );
        self
    }

    pub(super) fn reaches(self, name: &str, list: &[&str]) -> Self {
        self.group(
            name,
            GroupEdges::Reaches(names(&format!("group.{name}.reaches"), list)),
        )
    }

    pub(super) fn selects(self, name: &str, list: &[&str]) -> Self {
        self.group(
            name,
            GroupEdges::Selects(names(&format!("group.{name}.selects"), list)),
        )
    }

    pub(super) fn untracked_ignored(mut self, globs: &[&str]) -> Self {
        self.0.ignore_untracked = globs.iter().map(|g| pat(g)).collect();
        self
    }

    pub(super) fn compile(self) -> Compiled {
        match Compiled::new(self.0) {
            Ok(c) => c,
            Err(faults) => panic!("the model is invalid: {faults:#?}"),
        }
    }

    pub(super) fn faults(self) -> Vec<fastgate_diag::Diagnostic> {
        Compiled::new(self.0).expect_err("the model should be invalid")
    }
}

pub(super) fn changes(paths: &[&str]) -> Changes {
    Changes {
        paths: paths.iter().map(|s| s.to_string()).collect(),
        ..Changes::default()
    }
}

pub(super) fn plan(c: &Compiled, paths: &[&str]) -> Plan {
    fastgate_workspace::select::select(c, &changes(paths)).expect("selection succeeds")
}

pub(super) fn run(plan: &Plan) -> Vec<&str> {
    plan.run_names().collect()
}
