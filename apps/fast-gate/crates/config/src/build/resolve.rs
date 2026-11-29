//! Turns a read [`ProjectFile`] into the [`Config`] the rest of fast-gate uses: the selection
//! model, what each target runs, and the defaults. Checks that need one entry at a time live here;
//! checks that need the whole model, such as whether a name in `reaches` exists, belong to the
//! model's own validation in `fast-gate-select`.

use super::names::check_name;
use super::rules::{explicit_rule, owns_rule, patterns};
use super::values::command_fault;
use crate::build::duration;
use crate::de::Sourced;
use crate::keys::project::{self, ProjectFile, TargetDef};
use fast_gate_diag::{Diagnostic, Location, codes};
use fast_gate_select::model::{Group, Name};
use fast_gate_select::{GroupEdges, Model, Rung, SelectionKind, Target, Tier};
use std::collections::BTreeMap;
use std::time::Duration;

/// A loaded project config.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// `project.id`, when the file sets one.
    pub project_id: Option<String>,
    /// `defaults.tier`.
    pub tier: Tier,
    /// `defaults.budget`.
    pub budget: Duration,
    /// Everything selection needs.
    pub model: Model,
    /// What each target runs, by target name.
    pub runs: BTreeMap<String, Run>,
}

/// What one target runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Run {
    /// A program and its arguments, run from the project root.
    Command { argv: Vec<String> },
}

/// Builds the config, or every fault found on the way.
pub fn resolve(file: &ProjectFile) -> Result<Config, Vec<Diagnostic>> {
    let mut faults = Vec::new();
    let budget = budget_of(&file.defaults.budget, &mut faults);
    let tier = tier(file.defaults.tier.value);
    let mut model = Model {
        ignore_untracked: patterns(&file.selection.ignore_untracked, &mut faults),
        rules: file
            .rule
            .iter()
            .filter_map(|r| explicit_rule(r, &mut faults))
            .collect(),
        ..Model::default()
    };
    for (name, group) in &file.group {
        check_name(name, group, "group", &mut faults);
        if let Some(g) = group_of(group, &mut faults) {
            model.groups.insert(name.clone(), g);
        }
    }
    let mut runs = BTreeMap::new();
    for (name, target) in &file.target {
        check_name(name, target, "target", &mut faults);
        runs.extend(run_of(target, &mut faults).map(|run| (name.clone(), run)));
        model.rules.extend(owns_rule(name, target, &mut faults));
        let t = target_of(target, tier, &mut faults);
        model.targets.insert(name.clone(), t);
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    Ok(Config {
        project_id: file.project.id.as_ref().map(|s| s.value.clone()),
        tier,
        budget,
        model,
        runs,
    })
}

fn budget_of(budget: &Sourced<String>, faults: &mut Vec<Diagnostic>) -> Duration {
    duration::parse(&budget.value).unwrap_or_else(|_| {
        faults.extend(duration::fault(&budget.value, &budget.source, &budget.key));
        Duration::ZERO
    })
}

/// The model needs a file location for everything it holds. Only options come from variables
/// or flags, so a model entry without a file means the loader is wrong.
pub(super) fn location<T>(at: &Sourced<T>, faults: &mut Vec<Diagnostic>) -> Location {
    match at.source.location(&at.key) {
        Some(loc) => loc,
        None => {
            faults.push(Diagnostic::error(
                &codes::cli::INTERNAL,
                format!(
                    "`{}` came from {}, which cannot hold a model entry",
                    at.key, at.source
                ),
            ));
            Location::file("")
        }
    }
}

fn names(list: &[Sourced<String>], faults: &mut Vec<Diagnostic>) -> Vec<Name> {
    list.iter()
        .map(|n| Name {
            name: n.value.clone(),
            source: location(n, faults),
        })
        .collect()
}

fn group_of(group: &Sourced<project::GroupDef>, faults: &mut Vec<Diagnostic>) -> Option<Group> {
    let def = &group.value;
    let edges = match (&def.reaches, &def.selects) {
        (Some(r), None) => GroupEdges::Reaches(names(r, faults)),
        (None, Some(s)) => GroupEdges::Selects(names(s, faults)),
        (both, _) => {
            let cause = if both.is_some() {
                "the group sets both `reaches` and `selects`; keep one"
            } else {
                "the group sets neither `reaches` nor `selects`; an empty group is `reaches = []`"
            };
            faults.push(group.diagnostic(&codes::config::GROUP_EDGES, cause));
            return None;
        }
    };
    Some(Group {
        edges,
        description: def.description.clone(),
        source: location(group, faults),
    })
}

fn run_of(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) -> Option<Run> {
    match target.value.runner {
        project::Runner::Command => match &target.value.command {
            None => {
                let mut d = target.diagnostic(
                    &codes::config::MISSING_KEY,
                    "`command` is required when `runner = \"command\"`",
                );
                if let Some(loc) = &mut d.location {
                    loc.key = Some(format!("{}.command", target.key));
                }
                faults.push(d);
                None
            }
            Some(argv) => match command_fault(argv) {
                Some(d) => {
                    faults.push(d);
                    None
                }
                None => Some(Run::Command {
                    argv: argv.value.clone(),
                }),
            },
        },
    }
}

fn target_of(
    target: &Sourced<TargetDef>,
    default_tier: Tier,
    faults: &mut Vec<Diagnostic>,
) -> Target {
    let def = &target.value;
    Target {
        rung: match def.rung {
            project::Rung::Lint => Rung::Lint,
            project::Rung::Format => Rung::Format,
            project::Rung::Typecheck => Rung::Typecheck,
            project::Rung::Test => Rung::Test,
        },
        selection: match def.selection {
            project::Selection::Default => SelectionKind::Default,
            project::Selection::Affected => SelectionKind::Affected,
            project::Selection::OptIn => SelectionKind::OptIn,
        },
        tier: def.tier.map_or(default_tier, tier),
        reaches: names(&def.reaches, faults),
        reads: patterns(&def.reads, faults),
        covered_by: names(&def.covered_by, faults),
        // The `follows` key arrives with the lint and typecheck runners.
        follows: Vec::new(),
        description: def.description.clone(),
        source: location(target, faults),
    }
}

fn tier(t: project::Tier) -> Tier {
    match t {
        project::Tier::Fast => Tier::Fast,
        project::Tier::Heavy => Tier::Heavy,
    }
}
