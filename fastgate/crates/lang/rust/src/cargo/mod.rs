//! Cargo's view of a project: which Rust targets and Clippy checks a change reaches through the
//! declared workspace dependencies, and the advisory hints from tracked manifests.

mod catalog;
mod dependencies;
mod graph;
pub mod hints;
pub(crate) mod known;
pub mod readers;
mod scope;

pub use known::{answers, keep_on_disk, receive};
pub use scope::{Scopes, scope_changed, scoped_runs};

use catalog::Catalog;
use fastgate_workspace::config::{Loaded, RunKind, RustBuild};
use fastgate_workspace::select::{
    Changes, Outcome, Plan, Planned, Reason, Rung, SelectionKind, Why,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

struct ChangedPath<'a> {
    name: &'a str,
    absolute: PathBuf,
}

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
    let mut paths = all_paths(root, changes, outside);
    paths.retain(|change| cargo_input(&change.absolute));
    paths
}

fn all_paths<'a>(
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
        .map(|mut change| {
            let resolved = if cargo_input(&change.absolute) {
                fastgate_base::path::canonical(&change.absolute).ok()
            } else {
                in_real_folder(&change.absolute)
            };
            change.absolute = resolved.unwrap_or(change.absolute);
            change
        })
        .collect()
}

/// `path` with the links in its folders resolved. A link itself is the changed file, so it stays,
/// and a removed folder has none.
fn in_real_folder(path: &Path) -> Option<PathBuf> {
    path.ancestors().skip(1).find_map(|folder| {
        let real = fastgate_base::path::canonical(folder).ok()?;
        Some(real.join(path.strip_prefix(folder).ok()?))
    })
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
