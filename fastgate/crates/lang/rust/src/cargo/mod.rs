//! Cargo's view of a project: which Rust targets and Clippy checks a change reaches through the
//! declared workspace dependencies, and the advisory hints from tracked manifests.

mod catalog;
mod dependencies;
mod graph;
pub mod hints;
pub(crate) mod known;
mod not_green;
pub mod readers;
mod scope;

pub use known::{answers, keep_on_disk, receive, workspace_moved};
pub use not_green::{may_narrow, with_not_green};
pub use scope::{Scopes, scope_changed, scoped_runs};

use crate::cargo_files::{CONFIG_FOLDER, CONFIG_NAMES};
use catalog::Catalog;
use fastgate_base::toolchain_files;
use fastgate_workspace::config::{Loaded, RunKind, RustBuild};
use fastgate_workspace::select::{Changes, Plan, Reason, SelectionKind, Why};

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
/// typecheck rungs, share one `cargo metadata` call. Each `plan` call has its own deadline, so a
/// slow read for one rung cannot leave the next with no time. Make a new one for another snapshot
/// or a later moment, because Cargo's answer follows the tree.
pub struct Widen<'a> {
    loaded: &'a Loaded,
    catalog: Catalog<'a>,
}

impl<'a> Widen<'a> {
    pub fn new(loaded: &'a Loaded, changes: &'a Changes, outside: Option<&Path>) -> Self {
        let mut paths = changed_paths(&loaded.root, changes, outside);
        paths.retain(|change| {
            use fastgate_workspace::select::{Fate, trace};
            trace(&loaded.compiled, change.name, changes.tracking(change.name))
                .is_ok_and(|t| !t.readers.is_empty() || matches!(t.fate, Fate::Owned { .. }))
        });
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

        if !tests_only {
            widen_checks(self.loaded, &mut plan, &mut self.catalog, first);
        }
        plan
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
    let defaults = packages.is_empty() && !workspace;
    let (Some(graph), manifest) = catalog.for_manifest(manifest, None, defaults) else {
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
    let name = path.file_name()?.to_str()?;
    if toolchain_files::NAMES.contains(&name) {
        return path.parent();
    }
    let folder = path.parent()?;
    let config = CONFIG_NAMES.contains(&name) && folder.ends_with(CONFIG_FOLDER);
    folder.parent().filter(|_| config)
}
