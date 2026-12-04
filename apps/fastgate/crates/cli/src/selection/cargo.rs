//! Check a changed test plan against Cargo's declared workspace dependencies.

mod graph;
mod metadata;

use fastgate_config::{Loaded, RunKind, RustBuild};
use fastgate_select::{Changes, Outcome, Plan, Planned, Reason, Rung, SelectionKind, Why};
use metadata::Catalog;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

struct ChangedPath<'a> {
    name: &'a str,
    absolute: PathBuf,
}

pub(crate) fn widen(
    loaded: &Loaded,
    changes: &Changes,
    outside: Option<&Path>,
    mut plan: Plan,
    tests_only: bool,
) -> Plan {
    let paths = changed_paths(&loaded.root, changes, outside);
    if paths.is_empty() {
        return plan;
    }
    let mut catalog = Catalog::new(&loaded.root, &paths);
    widen_tests(loaded, &mut plan, &mut catalog, paths[0].name);
    if !tests_only {
        widen_checks(loaded, &mut plan, &mut catalog, paths[0].name);
    }
    plan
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
        if check.unit.tool != fastgate_lint::Tool::Clippy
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

fn rust_build(kind: &RunKind) -> Option<&RustBuild> {
    match kind {
        RunKind::CargoTest(test) => Some(&test.build),
        RunKind::Nextest(test) => Some(&test.build),
        RunKind::Command { .. } | RunKind::PerFile(_) | RunKind::Go(_) | RunKind::Parts(_) => None,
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
