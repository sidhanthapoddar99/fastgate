//! Cargo's view of a project: which Rust targets and Clippy checks a change reaches through the
//! declared workspace dependencies, and the advisory hints from tracked manifests.

mod catalog;
mod graph;
pub mod hints;
mod known;

pub use known::{answers, receive};

use catalog::Catalog;
use fastgate_workspace::config::{Loaded, Run, RunKind, RustBuild, RustScope};
use fastgate_workspace::select::{
    Changes, Outcome, Plan, Planned, Reason, Rung, SelectionKind, Why,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

struct ChangedPath<'a> {
    name: &'a str,
    absolute: PathBuf,
}

pub type Scopes = BTreeMap<String, RustScope>;

pub fn widen(
    loaded: &Loaded,
    changes: &Changes,
    outside: Option<&Path>,
    plan: Plan,
    tests_only: bool,
) -> Plan {
    Widen::new(loaded, changes, outside).plan(plan, tests_only)
}

/// Widens plans for one snapshot of changes through the Cargo graphs it reads once per manifest,
/// so selectors that widen the same changes at the same moment, such as a gate's lint and
/// typecheck rungs, share one `cargo metadata` call. Each `plan` call keeps its own deadline and
/// retries what an earlier call could not read, so a slow read for one rung cannot leave the
/// next with no time. Make a new one for another snapshot or a later moment, because Cargo's
/// answer follows the tree.
pub struct Widen<'a> {
    loaded: &'a Loaded,
    catalog: Catalog<'a>,
}

impl<'a> Widen<'a> {
    pub fn new(loaded: &'a Loaded, changes: &'a Changes, outside: Option<&Path>) -> Self {
        let paths = changed_paths(&loaded.root, changes, outside);
        Self {
            loaded,
            catalog: Catalog::new(&loaded.root, paths, false),
        }
    }

    /// `plan` with the targets and Clippy checks the changes reach through Cargo; only test
    /// targets when `tests_only`.
    pub fn plan(&mut self, mut plan: Plan, tests_only: bool) -> Plan {
        self.catalog.next_caller();
        let Some(first) = self.catalog.changes().first().map(|change| change.name) else {
            return plan;
        };
        widen_tests(self.loaded, &mut plan, &mut self.catalog, first);
        if !tests_only {
            widen_checks(self.loaded, &mut plan, &mut self.catalog, first);
        }
        plan
    }
}

pub fn scope_changed(
    loaded: &Loaded,
    changes: &Changes,
    outside: &Path,
    mut plan: Plan,
) -> (Plan, Scopes) {
    let paths = changed_paths(&loaded.root, changes, Some(outside));
    let Some(first) = paths.first().map(|change| change.name) else {
        return (plan, Scopes::new());
    };
    // Any other input can change the recipe or reach an unmodeled dependency.
    let narrow = paths.len() == changes.paths.len() + changes.outside.len()
        && paths
            .iter()
            .all(|change| change.absolute.extension().is_some_and(|ext| ext == "rs"))
        && loaded
            .config
            .runs
            .values()
            .any(|run| automatic_scope(run).is_some());
    let mut catalog = Catalog::new(&loaded.root, paths, narrow);
    widen_tests(loaded, &mut plan, &mut catalog, first);
    let scopes = if narrow {
        loaded
            .config
            .runs
            .iter()
            .filter_map(|(name, run)| {
                let build = automatic_scope(run)?;
                let (graph, manifest) = catalog.for_manifest(&build.manifest_declared, true);
                Some((name.clone(), graph?.scope(&manifest)?))
            })
            .collect()
    } else {
        Scopes::new()
    };
    (plan, scopes)
}

fn automatic_scope(run: &Run) -> Option<&RustBuild> {
    let RunKind::Rust(rust) = &run.kind else {
        return None;
    };
    let build = &rust.build;
    // Cargo interprets features and target selectors relative to the configured package
    // set. Keep the exact selection when the user gives any of these options.
    (build.packages.is_empty()
        && build.features.is_empty()
        && build.targets.is_default()
        && !rust.doc_only
        && rust.filter.is_none()
        && run.cwd.is_none()
        && run.env.is_empty()
        && run.wrap.is_empty()
        && run.needs.is_empty())
    .then_some(build)
}

fn widen_tests(loaded: &Loaded, plan: &mut Plan, catalog: &mut Catalog<'_>, path: &str) {
    let selected: BTreeSet<_> = plan
        .run
        .iter()
        .chain(plan.covered.iter().map(|c| &c.target))
        .map(|target| target.name.as_str())
        .collect();
    let added: Vec<_> = loaded
        .config
        .runs
        .iter()
        .filter(|(name, _)| {
            let target = &loaded.config.model.targets[*name];
            target.rung == Rung::Test
                && target.selection != SelectionKind::OptIn
                && !selected.contains(name.as_str())
        })
        .filter_map(|(name, run)| {
            let reason = rust_builds(loaded, &run.kind)
                .filter_map(|build| {
                    impact(catalog, &build.manifest_declared, &build.packages, false)
                })
                .min_by_key(|reason| matches!(reason.why, Why::CargoGraphUnavailable))?;
            Some(Planned {
                name: name.clone(),
                reasons: vec![reason],
            })
        })
        .collect();
    if !added.is_empty() {
        for target in &added {
            plan.reached.entry(target.name.clone()).or_default().extend(
                target
                    .reasons
                    .iter()
                    .map(|reason| reason.path.as_deref().unwrap_or(path).to_owned()),
            );
        }
        plan.run.extend(added);
        plan.run.sort_by(|a, b| a.name.cmp(&b.name));
        if plan.outcome == Outcome::AllIgnored {
            plan.outcome = Outcome::Selected;
        }
    }
}

fn widen_checks(loaded: &Loaded, plan: &mut Plan, catalog: &mut Catalog<'_>, path: &str) {
    for (name, check) in &loaded.config.checks {
        if check.unit.tool != fastgate_workspace::check::Tool::Clippy
            || loaded.config.model.targets[name].selection == SelectionKind::OptIn
        {
            continue;
        }
        let manifest = Path::new(&check.unit.root).join("Cargo.toml");
        let packages = check
            .unit
            .args
            .iter()
            .filter_map(|arg| arg.strip_prefix("--package=").map(str::to_owned))
            .collect::<Vec<_>>();
        if let Some(mut reason) = impact(catalog, &manifest, &packages, true) {
            reason.path.get_or_insert_with(|| path.to_owned());
            plan.cargo_checks
                .entry(name.clone())
                .or_default()
                .push(reason);
        }
    }
}

fn rust_builds<'a>(loaded: &'a Loaded, kind: &'a RunKind) -> impl Iterator<Item = &'a RustBuild> {
    let parts = match kind {
        RunKind::Parts(parts) => parts.as_slice(),
        _ => &[],
    };
    rust_build(kind).into_iter().chain(
        parts
            .iter()
            .filter_map(|name| rust_build(&loaded.config.runs[name].kind)),
    )
}

/// The Cargo build settings of a Rust target; `None` for any other runner.
pub fn rust_build(kind: &RunKind) -> Option<&RustBuild> {
    match kind {
        RunKind::Rust(test) => Some(&test.build),
        RunKind::Command { .. }
        | RunKind::PerFile(_)
        | RunKind::Go(_)
        | RunKind::Suite(_)
        | RunKind::Parts(_) => None,
    }
}

fn impact(
    catalog: &mut Catalog<'_>,
    manifest: &Path,
    packages: &[String],
    workspace: bool,
) -> Option<Reason> {
    let (Some(graph), manifest) = catalog.for_manifest(manifest, packages.is_empty() && !workspace)
    else {
        return Some(Reason {
            path: None,
            why: Why::CargoGraphUnavailable,
        });
    };
    graph.reason(&manifest, packages, workspace)
}

fn changed_paths<'a>(
    root: &Path,
    changes: &'a Changes,
    outside: Option<&Path>,
) -> Vec<ChangedPath<'a>> {
    changes
        .paths
        .iter()
        .map(|name| ChangedPath {
            name,
            absolute: root.join(name),
        })
        .chain(changes.outside.iter().filter_map(|name| {
            let absolute = outside_path(root, Path::new(name), outside)?;
            Some(ChangedPath { name, absolute })
        }))
        .filter(|change| cargo_input(&change.absolute))
        .map(|mut change| {
            if let Ok(path) = fastgate_base::path::canonical(&change.absolute) {
                change.absolute = path;
            }
            change
        })
        .collect()
}

fn outside_path(root: &Path, mut path: &Path, git: Option<&Path>) -> Option<PathBuf> {
    if path.is_absolute() {
        return Some(path.to_owned());
    }
    if let Some(top) = git {
        return Some(top.join(path));
    }
    let mut base = root;
    while let Ok(rest) = path.strip_prefix("..") {
        base = base.parent()?;
        path = rest;
    }
    Some(base.join(path))
}

fn cargo_input(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
        || path.ends_with("Cargo.toml")
        || path.ends_with("Cargo.lock")
        || cargo_settings_dir(path).is_some()
}

fn cargo_settings_dir(path: &Path) -> Option<&Path> {
    match path.file_name().and_then(|name| name.to_str()) {
        Some("rust-toolchain" | "rust-toolchain.toml") => path.parent(),
        Some("config" | "config.toml") => path
            .parent()
            .filter(|dir| dir.ends_with(".cargo"))
            .and_then(Path::parent),
        _ => None,
    }
}

/// The runs of the leaves `scopes` narrows, each a copy of the config's run with its scope
/// applied, for a run to use in place of the config's. Each keeps the target's whole build as its
/// group, to take its tests from when the build folder already holds it.
pub fn scoped_runs(runs: &BTreeMap<String, Run>, scopes: &Scopes) -> BTreeMap<String, Run> {
    scopes
        .iter()
        .filter_map(|(name, scope)| {
            let mut run = runs.get(name)?.clone();
            if let RunKind::Rust(settings) = &mut run.kind {
                let whole = crate::builds::group::whole(name, &settings.build);
                scope.apply_to(&mut settings.build);
                settings.build.group = Some(Box::new(whole));
            }
            Some((name.clone(), run))
        })
        .collect()
}
