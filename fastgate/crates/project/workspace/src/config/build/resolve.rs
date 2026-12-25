//! Turns a read [`ProjectFile`] into the [`Config`] the rest of fastgate uses: the selection
//! model, what each target runs, and the defaults. Checks that need one entry at a time live here;
//! checks that need the whole model, such as whether a name in `reaches` exists, belong to the
//! model's own validation in `fastgate-select`.

use super::graph::RunGraph;
use super::join::{Place, Resolver};
use super::names::{check_name, check_target};
use super::paths::{ExternalInput, Paths};
use super::rules::{boundaries, explicit_rule, patterns};
use super::runs::{Run, RunKind, Step, check_needs, run_of, step_of};
use super::settings::{BuildSettings, resolve_target};
use crate::config::de::Sourced;
use crate::config::keys::project::{self, ProjectFile, Runner, TargetDef};
use crate::config::keys::reuse::Reuse;
use crate::config::keys::share_builds::ShareBuilds;
use crate::config::keys::skip::EndDate;
use crate::config::keys::target::CacheInputs;
use crate::config::load::Layer;
use crate::select::model::{Group, Name};
use crate::select::{GroupEdges, Model, Rung, Target, Tier};
use fastgate_diag::{Diagnostic, Location, codes};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A loaded project config.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// `general.id`, when the file sets one.
    pub project_id: Option<String>,
    /// `general.show-insights`, defaulting to true.
    pub show_insights: bool,
    pub strip_session_env: Vec<String>,
    /// `[cache] env-mode = "strict"`: forward only declared variables and the built-in tool list.
    pub strict_env: bool,
    /// `[cache] reuse`: which earlier passes a run reuses.
    pub reuse: Reuse,
    /// `typescript.typecheck.checker = "tsc"`: `tsc` targets stay on tsc, never `bun check`.
    pub keeps_tsc: bool,
    /// `[cache] pass-env`: inherited names kept in both `inherit` and `strict` modes.
    pub pass_env: Vec<String>,
    /// `general.tier`.
    pub tier: Tier,
    /// `test.budget`.
    pub budget: Duration,
    /// `test.fail-fast`.
    pub fail_fast: bool,
    /// `[log]`: whether every run writes its log, and the folder that keeps it.
    pub log: Log,
    /// `gate.without`: the rungs the project leaves empty on purpose, each once, in order.
    pub gate_without: Vec<crate::config::keys::gate::GateRung>,
    /// The rungs that no boundary has a check for, although `gate.without` doesn't name them.
    pub gate_empty: Vec<crate::config::keys::gate::GateRung>,
    /// `gate.without-paths`: the changed sources each rung leaves unchecked on purpose.
    pub gate_without_paths: super::gate::WithoutPaths,
    /// `[merge]`: where `fastgate merge` lands branches and the commands around it.
    pub merge: Merge,
    /// `[vulnerabilities]`: what a gate does with a known vulnerability.
    pub vulnerabilities: super::vulnerabilities::Vulnerabilities,
    /// Everything selection needs.
    pub model: std::sync::Arc<Model>,
    /// What each target runs, by target name.
    pub runs: BTreeMap<String, Run>,
    /// Targets that require fresh test results even when the pass store is unavailable.
    pub fresh_results: BTreeSet<String>,
    /// The executable leaves and their prepare dependencies.
    pub graph: RunGraph,
    /// Native check runners, by target name.
    pub checks: BTreeMap<String, super::checks::Check>,
    /// The steps targets share, by name.
    pub steps: BTreeMap<String, Step>,
    /// The passwords and other secrets that the project's own service files show to everybody who
    /// reads them, such as the `test` of a local database.
    pub open_secrets: BTreeSet<String>,
    /// The blocks that make files which targets read.
    pub recipes: super::recipes::Recipes,
    pub external: Vec<ExternalInput>,
    /// `[rust]`: how the Rust test targets of one Cargo workspace build.
    pub rust: RustBuilds,
}

/// `[rust]` resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RustBuilds {
    /// Targets that agree build with one Cargo call.
    pub build_once: bool,
    /// What a run that selects exactly one target of a group builds.
    pub one_target: project::OneTarget,
    /// Which checkouts take turns on the project's Cargo build folders in fastgate's home.
    pub share_builds: ShareBuilds,
}

impl Default for RustBuilds {
    fn default() -> Self {
        Self {
            build_once: true,
            one_target: project::OneTarget::default(),
            share_builds: ShareBuilds::Auto,
        }
    }
}

/// `[log]` resolved: `dir` is the expanded folder, or `None` for the project's runs folder in
/// fastgate's home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Log {
    pub enabled: bool,
    pub dir: Option<std::path::PathBuf>,
}

impl Config {
    /// Whether the gate goes on with nothing on `rung`, because the project says so or has no such
    /// check.
    pub fn leaves_out(&self, rung: crate::config::keys::gate::GateRung) -> bool {
        self.gate_without.contains(&rung) || self.gate_empty.contains(&rung)
    }

    /// The chosen target and the leaves it executes.
    pub fn execution_names<'a>(&'a self, target: &'a str) -> impl Iterator<Item = &'a str> {
        let parts = match self.runs.get(target).map(|run| &run.kind) {
            Some(RunKind::Parts(parts)) => parts.as_slice(),
            _ => &[],
        };
        std::iter::once(target).chain(parts.iter().map(String::as_str))
    }

    /// The names a run of `target` can be asked by: its own, and each target it is a part of.
    pub fn run_as<'a>(&'a self, target: &'a str) -> impl Iterator<Item = &'a str> {
        self.model.run_as(target)
    }

    /// Refuse any step input or output whose path started leading to a different location.
    pub fn verify_step_paths(&self, root: &Path, step: &Step) -> fastgate_diag::Result<()> {
        if step.inputs.is_empty() && step.outputs.is_empty() {
            return Ok(());
        }
        super::paths::verify_step(root, &self.external, step)
    }
}

/// `[merge]` resolved: plain words, with their places dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Merge {
    /// The branch that branches land on, when the file names one.
    pub into: Option<String>,
    /// The version command's words, empty when the project has none.
    pub version: Vec<String>,
    /// The words of the command that runs after a landing, empty when there is none.
    pub after: Vec<String>,
}

impl Merge {
    fn of(section: &crate::config::keys::merge::MergeSection) -> Self {
        let words = |list: &[Sourced<String>]| list.iter().map(|word| word.value.clone()).collect();
        Self {
            into: section.into.as_ref().map(|into| into.value.clone()),
            version: words(&section.version),
            after: words(&section.after),
        }
    }
}

/// Whether the target starts anew each time, or uses something that no file of the project shows.
fn runs_fresh(target: &TargetDef) -> bool {
    let services = target.resources.as_ref();
    target.cache_inputs == CacheInputs::Never
        || !target.container_images.is_empty()
        || services.is_some_and(|list| !list.is_empty())
}

/// Tells each Rust target without a profile of its own about the manifests of all of them.
fn share_manifests(runs: &mut BTreeMap<String, Run>) {
    let manifests = runs.values().filter_map(|run| match &run.kind {
        RunKind::Rust(test) => Some(PathBuf::from(&test.build.manifest)),
        _ => None,
    });
    let manifests: BTreeSet<PathBuf> = manifests.collect();
    let manifests: Vec<PathBuf> = manifests.into_iter().collect();
    for run in runs.values_mut() {
        if matches!(run.kind, RunKind::Rust(ref test) if test.build.profile.is_none()) {
            run.rust_manifests.clone_from(&manifests);
        }
    }
}

/// Per-target winning setting places, kept on `Loaded` beside `Config` for `run --json`.
pub type SettingSources = BTreeMap<String, BTreeMap<String, Place>>;

/// Builds the config and its per-target winning setting places, or every fault found on the way.
pub fn resolve(
    file: &ProjectFile,
    layers: &[Layer],
    root: &Path,
    home: Option<&Path>,
) -> Result<(Config, SettingSources), Vec<Diagnostic>> {
    let mut faults = Vec::new();
    let paths = Paths::new(root, home, file, &mut faults);
    let resolver = Resolver::new(layers);
    let budget = resolver.default_budget(&mut faults);
    let default_tier = resolver.tier();
    let log = log_of(&file.log, root, home, &mut faults);
    let mut model = Model {
        fastignore: file.fastignore.clone(),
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
    boundaries(file, &mut model, &mut faults);
    let mut runs = BTreeMap::new();
    let mut setting_sources = BTreeMap::new();
    let mut checks = BTreeMap::new();
    let strip_session_env: Vec<_> = file
        .cache
        .strip_session_env
        .iter()
        .map(|name| name.value.clone())
        .collect();
    let pass_env: Vec<_> = file
        .cache
        .pass_env
        .iter()
        .map(|name| name.value.clone())
        .collect();
    check_data_names(file, &mut faults);
    for pass in &file.cache.pass_env {
        if let Some(strip) = file
            .cache
            .strip_session_env
            .iter()
            .find(|strip| strip.value == pass.value)
        {
            faults.push(pass.diagnostic(
                &codes::config::BAD_VALUE,
                format!(
                    "`{}` cannot appear in both `cache.pass-env` and `cache.strip-session-env` (also set in {})",
                    pass.value, strip.source
                ),
            ));
        }
    }
    let test_profile = resolver.rust_test_profile();
    let strict_profile_packages = resolver.rust_test_profile_strict_packages();
    let mut fresh_results = BTreeSet::new();
    for (name, target) in &file.target {
        if runs_fresh(&target.value) {
            fresh_results.insert(name.clone());
        }
        check_target(name, target, &mut faults);
        check_lease_env(&target.value.env, &mut faults);
        super::resources::target(file, &target.value, &mut faults);
        let effective_tier = resolver.target_tier(name);
        let mut t = target_of(target, effective_tier, &mut faults);
        let database = target.value.database.as_ref();
        if let Some((name, db)) = database.and_then(|name| file.database.get_key_value(&name.value))
        {
            t.database = Some(name.clone());
            model
                .databases
                .entry(name.clone())
                .or_insert_with(|| super::database::paths(&db.value, root));
        }
        let heavy = t.tier == Tier::Heavy;
        if let Some(tool) = target.value.runner.tool() {
            checks.extend(
                super::checks::resolve(name, target, tool, &resolver, &mut faults)
                    .map(|check| (name.clone(), check)),
            );
        } else {
            faults.extend(super::runs::not_built(target));
            let fast_budget = resolver.target_fast_budget(target.value.runner, &mut faults);
            if let Some(mut run) = run_of(target, heavy, fast_budget, &paths, &mut faults) {
                let database = run.database.as_ref().and_then(|n| file.database.get(n));
                run.connections_per_case = database.map(|db| db.value.connections_per_case());
                apply_joined_run(
                    name,
                    &resolver,
                    &test_profile,
                    &strict_profile_packages,
                    (target.value.runner, &mut run),
                );
                super::resources::pytest_batch(file, &target.value, &mut run, &mut faults);
                let (effective, sources) = resolve_target(&resolver, name, &target.value, &run);
                run.settings = effective;
                setting_sources.insert(name.clone(), sources);
                runs.insert(name.clone(), run);
            }
        }
        model.targets.insert(name.clone(), t);
    }
    share_manifests(&mut runs);
    model.parts = parts_of(&runs);
    for def in file.database.values() {
        faults.extend(super::database::merged_faults(def));
    }
    super::runs::check_parts(&file.target, &mut faults);
    super::runs::check_databases(file, &mut faults);
    super::resources::check(file, &mut faults);
    let today = EndDate::at(std::time::SystemTime::now());
    super::skips::apply(file, today, &mut runs, &mut faults);
    let vulnerabilities =
        super::vulnerabilities::resolve(&file.vulnerabilities, today, &mut faults);
    let steps = steps_of(file, &paths, &mut faults);
    made_from((file, root), &runs, &steps, &mut model);
    let recipes = super::recipes::recipes_of(file, &paths, &mut faults);
    let after = super::after::of(file, &mut faults);
    for (name, target) in &mut model.targets {
        target
            .made_from
            .extend(super::recipes::made_from(&recipes, name));
    }
    super::recipes::forgotten(&recipes, &model.targets, &mut faults);
    let gate_without = super::gate::without(&file.gate.without, &model, &mut faults);
    let gate_empty: Vec<_> = file.gate.empty.iter().map(|rung| rung.value).collect();
    let none = [&gate_without[..], &gate_empty[..]].concat();
    let gate_without_paths = super::gate::without_paths(&file.gate, &none, &mut faults);
    if !faults.is_empty() {
        return Err(faults);
    }
    Ok((
        Config {
            project_id: file.general.id.as_ref().map(|s| s.value.clone()),
            show_insights: resolver.show_insights(),
            strip_session_env,
            reuse: file.cache.reuse.value,
            keeps_tsc: resolver.typescript_keeps_tsc(),
            strict_env: file.cache.env_mode.value == project::EnvMode::Strict,
            pass_env,
            tier: default_tier,
            budget,
            fail_fast: resolver.fail_fast(),
            log,
            gate_without,
            gate_empty,
            gate_without_paths,
            merge: Merge::of(&file.merge),
            vulnerabilities,
            model: model.into(),
            fresh_results,
            graph: RunGraph::compile(&runs, &after),
            runs,
            checks,
            steps,
            open_secrets: super::resources::open_secrets(file),
            recipes,
            external: paths.external,
            rust: RustBuilds {
                build_once: resolver.rust_build_once(),
                one_target: resolver.rust_one_target(),
                share_builds: resolver.rust_share_builds(),
            },
        },
        setting_sources,
    ))
}

/// Says for each target what its steps and resources are made from, inside the checkout.
fn made_from(
    (file, root): (&ProjectFile, &Path),
    runs: &BTreeMap<String, Run>,
    steps: &BTreeMap<String, Step>,
    model: &mut Model,
) {
    for (name, run) in runs {
        let Some(target) = model.targets.get_mut(name) else {
            continue;
        };
        let resources = file.service_closure(run.resources.iter().map(String::as_str));
        let resources = resources
            .into_iter()
            .filter_map(|name| file.resource.get(name));
        let made = resources.flat_map(|resource| super::resources::inputs(resource, root));
        target.made_from = super::runs::inputs(steps, &run.needs);
        target.made_from.extend(made);
    }
}

/// Each target that runs others in its place, with those.
fn parts_of(runs: &BTreeMap<String, Run>) -> BTreeMap<String, Vec<String>> {
    let parts = runs.iter().filter_map(|(name, run)| match &run.kind {
        RunKind::Parts(parts) => Some((name.clone(), parts.clone())),
        _ => None,
    });
    parts.collect()
}

fn apply_joined_run(
    name: &str,
    resolver: &Resolver,
    test_profile: &crate::config::TestProfile,
    strict_profile_packages: &BTreeMap<String, crate::config::Source>,
    (runner, run): (Runner, &mut Run),
) {
    let parallel = || resolver.target_parallel(name, runner, Rung::Test);
    match &mut run.kind {
        RunKind::Rust(test) => {
            test.parallel = parallel();
            if test.build.profile.is_none() {
                test.build.settings = BuildSettings {
                    profile: Box::new(test_profile.clone()),
                };
                run.strict_profile_packages = strict_profile_packages.clone();
                run.explicit_profile_debug = resolver.rust_test_profile_debug_is_explicit();
            }
        }
        RunKind::Go(go) => go.parallel = parallel(),
        RunKind::Suite(suite) => suite.parallel = parallel(),
        RunKind::Command { .. } | RunKind::PerFile(_) | RunKind::Parts(_) => {}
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
        crate::config::load::path::expand(root, home, &dir.value)
            .map_err(|why| faults.push(dir.diagnostic(&codes::config::BAD_VALUE, why)))
            .ok()
    });
    Log {
        enabled: section.enabled.value,
        dir,
    }
}

pub(super) fn check_lease_env(
    env: &BTreeMap<String, Sourced<String>>,
    faults: &mut Vec<Diagnostic>,
) {
    for (name, value) in env
        .iter()
        .filter(|(name, _)| name.starts_with(fastgate_base::env::LEASE_ENV))
    {
        faults.push(value.diagnostic(
            &codes::config::BAD_VALUE,
            format!("{name} comes from the queue grant"),
        ));
    }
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
        rung: def.rung,
        selection: def.selection,
        tier: def.tier.unwrap_or(default_tier),
        reaches: names(&def.reaches, faults),
        reads: patterns(&def.reads, faults),
        rewrites: patterns(&def.rewrites, faults),
        database: None,
        covered_by: names(&def.covered_by, faults),
        follows: if def.rung != Rung::Test && def.follows.is_empty() {
            names(def.boundary.as_slice(), faults)
        } else {
            names(&def.follows, faults)
        },
        made_from: Vec::new(),
        description: def.description.clone(),
        source: location(target, faults),
    }
}

fn check_data_names(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    for (path, names) in &file.cache.data_names {
        if !fastgate_base::path::checkout_label(path)
            || fastgate_base::forbidden(Path::new(path))
            || path.contains(['*', '?', '[', ']', '{', '}'])
        {
            faults.push(names.diagnostic(
                &codes::config::BAD_VALUE,
                "use one exact project-relative script path",
            ));
        }
        if names.value.is_empty()
            || names.value.iter().any(|name| {
                !fastgate_base::path::checkout_label(name)
                    || name.starts_with('-')
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            faults.push(names.diagnostic(
                &codes::config::BAD_VALUE,
                "list exact bare filenames without globs, options or paths",
            ));
        }
    }
}
