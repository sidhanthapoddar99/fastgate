//! Turns a read [`ProjectFile`] into the [`Config`] the rest of fastgate uses: the selection
//! model, what each target runs, and the defaults. Checks that need one entry at a time live here;
//! checks that need the whole model, such as whether a name in `reaches` exists, belong to the
//! model's own validation in `fastgate-select`.

use super::graph::RunGraph;
use super::names::check_name;
use super::paths::{ExternalInput, Paths};
use super::rules::{explicit_rule, owns_rule, patterns};
use super::runs::{Run, RunKind, Step, check_needs, run_of, step_of};
use crate::build::duration;
use crate::de::Sourced;
use crate::keys::project::{self, ProjectFile, TargetDef};
use fastgate_diag::{Diagnostic, Location, codes};
use fastgate_select::model::{Group, Name};
use fastgate_select::{GroupEdges, Model, Rung, SelectionKind, Target, Tier};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// A loaded project config.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// `project.id`, when the file sets one.
    pub project_id: Option<String>,
    pub deterministic_apart_from_traced_inputs: bool,
    pub result_cache_clock_ttl: Option<Duration>,
    pub strip_session_env: Vec<String>,
    /// Explicit environment names on strict targets, used by command result caching.
    pub strict_target_environments: BTreeMap<String, Vec<String>>,
    /// `defaults.tier`.
    pub tier: Tier,
    /// `defaults.budget`.
    pub budget: Duration,
    /// `defaults.fail_fast`.
    pub fail_fast: bool,
    /// `[log]`: whether every run writes its log, and the folder that keeps it.
    pub log: Log,
    /// Everything selection needs.
    pub model: Model,
    /// What each target runs, by target name.
    pub runs: BTreeMap<String, Run>,
    /// The executable leaves and their prepare dependencies.
    pub graph: RunGraph,
    /// Native check runners, by target name.
    pub checks: BTreeMap<String, super::checks::Check>,
    /// The steps targets share, by name.
    pub steps: BTreeMap<String, Step>,
    pub external: Vec<ExternalInput>,
}

/// `[log]` resolved: `dir` is the expanded folder, or `None` for the project's runs folder in
/// fastgate's home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Log {
    pub enabled: bool,
    pub dir: Option<std::path::PathBuf>,
}

impl Config {
    /// The chosen target and the leaves it executes.
    pub fn execution_names<'a>(&'a self, target: &'a str) -> impl Iterator<Item = &'a str> {
        let parts = match self.runs.get(target).map(|run| &run.kind) {
            Some(RunKind::Parts(parts)) => parts.as_slice(),
            _ => &[],
        };
        std::iter::once(target).chain(parts.iter().map(String::as_str))
    }

    /// Refuse any step input or output whose path started leading to a different location.
    pub fn verify_step_paths(&self, root: &Path, step: &Step) -> fastgate_diag::Result<()> {
        if step.inputs.is_empty() && step.outputs.is_empty() {
            return Ok(());
        }
        super::paths::verify_step(root, &self.external, step)
    }
}

/// Builds the config, or every fault found on the way.
pub fn resolve(
    file: &ProjectFile,
    root: &Path,
    home: Option<&Path>,
) -> Result<Config, Vec<Diagnostic>> {
    let mut faults = Vec::new();
    let paths = Paths::new(root, home, file, &mut faults);
    let budget = budget_of(&file.defaults.budget, &mut faults);
    let result_cache_clock_ttl = file
        .project
        .result_cache_clock_ttl
        .as_ref()
        .map(|ttl| budget_of(ttl, &mut faults));
    let tier = tier(file.defaults.tier.value);
    let log = log_of(&file.log, root, home, &mut faults);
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
    let mut checks = BTreeMap::new();
    let strip_session_env: Vec<_> = file
        .cache
        .strip_session_env
        .iter()
        .map(|name| name.value.clone())
        .collect();
    for (name, target) in &file.target {
        check_name(name, target, "target", &mut faults);
        super::runs::check_presubmit(target, file.defaults.rust_runner.value, &mut faults);
        check_lease_env(&target.value.env, &mut faults);
        check_audit_env(name, target, &strip_session_env, &mut faults);
        model.rules.extend(owns_rule(name, target, &mut faults));
        let t = target_of(target, tier, &mut faults);
        let heavy = t.tier == Tier::Heavy;
        if let Some(tool) = target.value.runner.tool() {
            checks.extend(
                super::checks::resolve(name, target, tool, &mut faults)
                    .map(|check| (name.clone(), check)),
            );
        } else {
            runs.extend(
                run_of(
                    target,
                    file.defaults.rust_runner.value,
                    heavy,
                    budget,
                    &paths,
                    &mut faults,
                )
                .map(|run| (name.clone(), run)),
            );
        }
        model.targets.insert(name.clone(), t);
    }
    for def in file.database.values() {
        faults.extend(super::database::merged_faults(def));
    }
    super::runs::check_parts(&file.target, &mut faults);
    let steps = steps_of(file, &paths, &mut faults);
    if !faults.is_empty() {
        return Err(faults);
    }
    Ok(Config {
        project_id: file.project.id.as_ref().map(|s| s.value.clone()),
        deterministic_apart_from_traced_inputs: file
            .project
            .deterministic_apart_from_traced_inputs
            .as_ref()
            .is_some_and(|declared| declared.value),
        result_cache_clock_ttl,
        strip_session_env,
        strict_target_environments: file
            .target
            .iter()
            .filter_map(|(name, target)| {
                let audit = &target.value.audit;
                audit
                    .strict
                    .then_some(audit.environment.as_ref()?)
                    .map(|names| (name.clone(), names.clone()))
            })
            .collect(),
        tier,
        budget,
        fail_fast: file.defaults.fail_fast.value,
        log,
        model,
        graph: RunGraph::compile(&runs),
        runs,
        checks,
        steps,
        external: paths.external,
    })
}

fn check_audit_env(
    name: &str,
    target: &Sourced<TargetDef>,
    strip_session_env: &[String],
    faults: &mut Vec<Diagnostic>,
) {
    for (index, variable) in target.value.audit.environment.iter().flatten().enumerate() {
        if crate::session_environment::strips(variable.as_str().as_ref(), strip_session_env)
            && !target.value.env.contains_key(variable)
        {
            let why = format!(
                "`{variable}` is removed from the inherited environment. Supply it in the target's `env` or remove it from `audit.environment`."
            );
            let key = format!("target.{name}.audit.environment[{index}]");
            faults.push(
                target
                    .source
                    .place(Diagnostic::error(&codes::config::BAD_VALUE, why), &key),
            );
        }
    }
}

/// The steps targets share, by name, with every `needs` checked against them.
fn steps_of(
    file: &ProjectFile,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> BTreeMap<String, Step> {
    let mut steps = BTreeMap::new();
    for (name, step) in &file.step {
        check_name(name, step, "step", faults);
        check_lease_env(&step.value.env, faults);
        steps.extend(step_of(name, step, paths, faults).map(|s| (name.clone(), s)));
    }
    check_needs(&file.target, &file.step, faults);
    steps
}

/// `[log]` with its folder expanded the way every path in the file is.
fn log_of(
    section: &project::LogSection,
    root: &Path,
    home: Option<&Path>,
    faults: &mut Vec<Diagnostic>,
) -> Log {
    let dir = section.dir.as_ref().and_then(|dir| {
        crate::load::path::expand(root, home, &dir.value)
            .map_err(|why| faults.push(dir.diagnostic(&codes::config::BAD_VALUE, why)))
            .ok()
    });
    Log {
        enabled: section.enabled.value,
        dir,
    }
}

fn check_lease_env(env: &BTreeMap<String, Sourced<String>>, faults: &mut Vec<Diagnostic>) {
    for (name, value) in env
        .iter()
        .filter(|(name, _)| name.starts_with("FASTGATE_LEASE"))
    {
        faults.push(value.diagnostic(
            &codes::config::BAD_VALUE,
            format!("{name} comes from the queue grant"),
        ));
    }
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
        follows: names(&def.follows, faults),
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
