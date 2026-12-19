//! The packages of a Rust target that a change reaches, for a run that builds only those.

use super::catalog::Catalog;
use super::graph::{Graph, Scoped};
use super::{ChangedPath, all_paths, cargo_input, readers};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{DataReaders, Loaded, Run, RunKind, RustBuild, RustScope};
use fastgate_workspace::select::{Changes, Fate, Plan, Planned, Reason, Why};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub type Scopes = BTreeMap<String, RustScope>;

/// `plan` with the targets the changes reach through Cargo, and the scope of each Rust target that
/// runs only some of its packages. A change that holds a file Cargo knows nothing of narrows only
/// a target that says who reads such files. `Err` when what it says does not fit the `tracked`
/// files or Cargo's workspace, because the readers of a moved file would then be left out.
pub fn scope_changed(
    loaded: &Loaded,
    changes: &Changes,
    outside: &Path,
    tracked: Option<&[String]>,
    mut plan: Plan,
) -> Result<(Plan, Scopes), Vec<Diagnostic>> {
    let selected: BTreeSet<_> = plan
        .run
        .iter()
        .flat_map(|t| match &loaded.config.runs[&t.name].kind {
            RunKind::Parts(names) => names.iter().collect::<Vec<_>>(),
            _ => vec![&t.name],
        })
        .collect();
    let all = all_paths(&loaded.root, changes, Some(outside));
    let placed = all.len() == changes.paths.len() + changes.outside.len();
    let (paths, data): (Vec<_>, Vec<_>) = all
        .into_iter()
        .filter(|path| {
            selected.iter().any(|n| {
                plan.reached
                    .get(*n)
                    .is_some_and(|paths| paths.contains(path.name))
            })
        })
        .partition(|change| cargo_input(&change.absolute));
    let candidates: Vec<_> = loaded
        .config
        .runs
        .iter()
        .filter(|(name, _)| selected.contains(name))
        .filter_map(|(name, run)| Some((name, automatic_scope(run)?, data_readers(run))))
        .filter(|(_, _, readers)| data.is_empty() || readers.is_some())
        .collect();
    let first = paths.first().map(|change| change.name);
    // Any other input of Cargo can change the recipe or reach an unmodeled dependency.
    let narrow = placed && !candidates.is_empty() && paths.iter().all(is_rust);
    let mut catalog = Catalog::new(&loaded.root, paths, narrow);
    let mut scopes = Scopes::new();
    if !narrow || (first.is_none() && data.is_empty()) {
        return Ok((plan, scopes));
    }
    let data = read_by_some_target(data, &plan);
    for (name, build, readers) in candidates {
        if let Some(path) = database_path(loaded, name, changes) {
            explain(loaded, &mut plan, name, &[every(path, DATABASE)]);
            continue;
        }
        let (graph, manifest) = catalog.for_manifest(&build.manifest_declared, true);
        let Some(graph) = graph else { continue };
        let scoped = match readers.filter(|_| !data.is_empty()) {
            None => Scoped::from(graph.scope(&manifest)),
            Some(readers) => said(graph, &manifest, changes, &data, readers, tracked)?,
        };
        explain(loaded, &mut plan, name, &scoped.reasons);
        scopes.extend(scoped.scope.map(|scope| (name.clone(), scope)));
    }
    Ok((plan, scopes))
}

const DATABASE: &str =
    "it builds or serves the test database that every case of the target runs on";

/// A changed path that builds or serves the target's test database. Any case of any package may
/// read the database, so the change narrows the target to no package.
fn database_path<'c>(loaded: &Loaded, target: &str, changes: &'c Changes) -> Option<&'c str> {
    let compiled = &loaded.compiled;
    if !compiled.has_database(target) {
        return None;
    }
    let mut paths = changes.paths.iter().map(String::as_str);
    paths.find(|path| compiled.database_read(target, path).is_some())
}

/// What a target runs when `readers` says who reads its `data` files.
fn said(
    graph: &Graph,
    manifest: &Path,
    changes: &Changes,
    data: &[ChangedPath<'_>],
    readers: &DataReaders,
    tracked: Option<&[String]>,
) -> Result<Scoped, Vec<Diagnostic>> {
    let mut faults = graph.missing(readers);
    let Some(tracked) = tracked else {
        return if faults.is_empty() {
            Ok(Scoped::default())
        } else {
            Err(faults)
        };
    };
    faults.extend(readers::unmatched(readers, tracked, &changes.paths));
    if !faults.is_empty() {
        return Err(faults);
    }
    // The globs are relative to the project's folder, so they cannot name a file beyond it.
    let beyond = |file: &&ChangedPath<'_>| changes.paths.iter().all(|path| path != file.name);
    Ok(if let Some(file) = data.iter().find(beyond) {
        Scoped::every(file.name, "it is outside the project's folder")
    } else if let Some(path) = readers::drawn(data) {
        Scoped::every(path, readers::DRAWN)
    } else {
        graph.scope_with_data(manifest, data, readers)
    })
}

/// The `data` files that a rule does not ignore. One that it does has no reader, as for every
/// target, unless the `reads` of a target still name it.
fn read_by_some_target<'a>(mut data: Vec<ChangedPath<'a>>, plan: &Plan) -> Vec<ChangedPath<'a>> {
    let ignored: BTreeSet<_> = plan
        .paths
        .iter()
        .filter(|path| matches!(path.fate, Fate::Ignored { .. }) && path.readers.is_empty())
        .map(|path| path.path.as_str())
        .collect();
    data.retain(|file| !ignored.contains(file.name));
    data
}

/// Why every package runs because of `path`.
pub(super) fn every(path: &str, because: &'static str) -> Reason {
    Reason {
        path: Some(path.to_owned()),
        why: Why::CargoEvery { because },
    }
}

fn is_rust(change: &ChangedPath<'_>) -> bool {
    let extension = change.absolute.extension();
    extension.is_some_and(|extension| extension == "rs")
}

/// Adds `reasons` to the targets that run the Rust target `leaf`, what takes every package first.
fn explain(loaded: &Loaded, plan: &mut Plan, leaf: &str, reasons: &[Reason]) {
    let runs_it = |target: &Planned| match loaded.config.runs.get(&target.name) {
        Some(run) => match &run.kind {
            RunKind::Parts(parts) => parts.iter().any(|part| part == leaf),
            _ => target.name == leaf,
        },
        None => false,
    };
    let covered = plan.covered.iter_mut().map(|covered| &mut covered.target);
    for target in plan.run.iter_mut().chain(covered).filter(|it| runs_it(it)) {
        for reason in reasons {
            match reason.why {
                _ if target.reasons.contains(reason) => {}
                Why::CargoEvery { .. } => target.reasons.insert(0, reason.clone()),
                _ => target.reasons.push(reason.clone()),
            }
        }
    }
}

pub(super) fn data_readers(run: &Run) -> Option<&DataReaders> {
    match &run.kind {
        RunKind::Rust(rust) => rust.data_readers.as_ref(),
        _ => None,
    }
}

pub(super) fn automatic_scope(run: &Run) -> Option<&RustBuild> {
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
