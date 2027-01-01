//! The packages of a Rust target that a change reaches, for a run that builds only those.

use super::catalog::Catalog;
use super::graph::{Graph, Scoped, Selects};
use super::readers;
use super::{ChangedPath, all_paths, cargo_input};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{DataReaders, Loaded, Run, RunKind, RustBuild, RustScope};
use fastgate_workspace::select::{
    Changes, Plan, Planned, Reason, SelectionKind, UnverifiedInput, Why,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub type Scopes = BTreeMap<String, RustScope>;

/// `plan` with the targets the changes reach through Cargo, and the scope of each Rust target that
/// runs only some of its packages. A target runs whole when a changed file that Cargo knows nothing
/// of counts for it and no `data-readers` glob promises who reads it, or when an `unverified`
/// input may change it.
pub fn scope_changed(
    loaded: &Loaded,
    changes: &Changes,
    outside: &Path,
    unverified: &[UnverifiedInput],
    tracked: Option<&[String]>,
    mut plan: Plan,
    warnings: &mut Vec<Diagnostic>,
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
    // What reached no selected target decides nothing here.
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
    let mut candidates = candidates(loaded, &plan, &data);
    let unsure = unsure(loaded, unverified);
    candidates.retain(|it| selected.contains(it.name) && !unsure.contains(it.name.as_str()));
    // Any other input of Cargo can change the recipe or reach an unmodeled dependency.
    let narrow = placed && !candidates.is_empty() && paths.iter().all(is_rust);
    let mut scopes = Scopes::new();
    if !narrow || (paths.is_empty() && data.is_empty()) {
        return Ok((plan, scopes));
    }
    let mut catalog = Catalog::new(&loaded.root, paths, narrow);
    let mut wider = None;
    for candidate in candidates {
        let name = candidate.name;
        if let Some(path) = service_path(loaded, &plan, name) {
            explain(loaded, &mut plan, name, &[every(&path, SERVICE)]);
            continue;
        }
        let own_data: Vec<_> = data
            .iter()
            .filter(|file| counts(&plan, name, file.name))
            .map(|file| ChangedPath {
                name: file.name,
                absolute: file.absolute.clone(),
            })
            .collect();
        let scoped =
            candidate.scope(&mut catalog, &plan, changes, &own_data, tracked, &mut wider)?;
        explain(loaded, &mut plan, name, &scoped.reasons);
        scopes.extend(scoped.scope.map(|scope| (name.clone(), scope)));
    }
    if let Some(name) = wider {
        warnings.push(Diagnostic::warning(
            &fastgate_diag::codes::select::CARGO_OFFLINE,
            format!(
                "Cargo could not supply the dependency graph offline, so `{name}` keeps its full package selection"
            ),
        )
        .about("Cargo's dependency graph"));
    }
    Ok((plan, scopes))
}

/// A target that a change may narrow.
struct Candidate<'c> {
    name: &'c String,
    build: &'c RustBuild,
    /// The folder where Cargo starts, when it is not the project's.
    from: Option<&'c Path>,
    readers: Option<&'c DataReaders>,
}

/// Each Rust target that can say which of its packages the change reaches. A file of `data`, which
/// Cargo knows nothing of, keeps a target whole unless `data-readers` is set on it.
fn candidates<'c>(loaded: &'c Loaded, plan: &Plan, data: &[ChangedPath<'_>]) -> Vec<Candidate<'c>> {
    let candidate = |(name, run): (&'c String, &'c Run)| {
        let (build, from) = for_sources(run)?;
        let has_data = data.iter().any(|file| counts(plan, name, file.name));
        if has_data && (!build.features.is_empty() || loaded.config.has_prerequisites(name)) {
            return None;
        }
        let readers = data_readers(run);
        (!has_data || readers.is_some()).then_some(Candidate {
            name,
            build,
            from,
            readers,
        })
    };
    loaded.config.runs.iter().filter_map(candidate).collect()
}

impl Candidate<'_> {
    /// What the target runs. `None` for all of it, as where Cargo gives no graph.
    fn scope(
        &self,
        catalog: &mut Catalog<'_>,
        plan: &Plan,
        changes: &Changes,
        data: &[ChangedPath<'_>],
        tracked: Option<&[String]>,
        wider: &mut Option<String>,
    ) -> Result<Scoped, Vec<Diagnostic>> {
        let build = self.build;
        let defaults = build.packages.is_empty();
        let (graph, manifest) = catalog.for_manifest(&build.manifest_declared, self.from, defaults);
        if graph.is_none_or(|graph| !graph.resolved()) && wider.is_none() {
            *wider = Some(self.name.clone());
        }
        let Some(graph) = graph else {
            return Ok(Scoped::default());
        };
        let selects = Selects {
            manifest: &manifest,
            packages: &build.packages,
            counts: &|path| counts(plan, self.name, path),
        };
        match self.readers.filter(|_| !data.is_empty()) {
            None => {
                let scope = graph.scope(selects);
                // An integration target named on its own can change which programs Cargo
                // builds. Keep the package when its features require the declared call.
                let scope = scope.map(|scope| match scope {
                    RustScope::Integration { package, .. } if !build.features.is_empty() => {
                        RustScope::Packages(vec![package])
                    }
                    scope => scope,
                });
                Ok(Scoped::from(scope))
            }
            Some(readers) => said(graph, selects, changes, data, readers, tracked),
        }
    }
}

/// What a target runs when `readers` promises who reads matching `data` files.
fn said(
    graph: &Graph,
    selects: Selects<'_>,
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
    if let Some(file) = data.iter().find(beyond) {
        return Ok(Scoped::every(
            file.name,
            "it is outside the project's folder",
        ));
    }
    let scoped = graph.scope_with_data(selects, data, readers);
    // Only draw the 1-in-100 audit when `data-readers` actually narrowed the run.
    if scoped.scope.is_some()
        && let Some(path) = readers::drawn(data)
    {
        return Ok(Scoped::every(path, readers::DRAWN));
    }
    Ok(scoped)
}

/// The targets that one of `inputs` may change, which no list of packages can say. An input does not
/// name those that run by name alone, so each may change them.
fn unsure<'l>(loaded: &'l Loaded, inputs: &'l [UnverifiedInput]) -> BTreeSet<&'l str> {
    if inputs.is_empty() {
        return BTreeSet::new();
    }
    let targets = loaded.config.model.targets.iter();
    let by_name = targets.filter(|(_, target)| target.selection == SelectionKind::OptIn);
    let named = inputs.iter().flat_map(|input| &input.targets);
    let all = named.chain(by_name.map(|(name, _)| name));
    all.flat_map(|name| loaded.config.execution_names(name))
        .collect()
}

/// Whether the changed `path` counts for `target`. Each does for a target that no path is known to
/// have reached, because nobody knows then which one selected it.
fn counts(plan: &Plan, target: &str, path: &str) -> bool {
    let reached = plan.reached.get(target);
    reached.is_none_or(|paths| paths.contains(path))
}

const SERVICE: &str = "a service that any of its tests may use is made from it";

/// A changed path that a service of the target (or one it depends on) is made from, via `reads`,
/// its resource file, or a command-named file. Any case of any package may use the service, so the
/// change narrows the target to no package.
fn service_path(loaded: &Loaded, plan: &Plan, target: &str) -> Option<String> {
    let resources = &loaded.config.runs.get(target)?.resources;
    if resources.is_empty() {
        return None;
    }
    let services = fastgate_run::verdict_cache::with_depended(loaded, resources);
    let paths: Vec<String> = plan.paths.iter().map(|path| path.path.clone()).collect();
    let changed = fastgate_run::verdict_cache::resource_changes(loaded, &paths);
    services.iter().find_map(|name| changed.get(name).cloned())
}

/// Why every package runs because of `path`.
fn every(path: &str, because: &'static str) -> Reason {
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
    for target in plan.run.iter_mut().filter(|it| runs_it(it)) {
        for reason in reasons.iter().rev() {
            if !target.reasons.contains(reason) {
                target.reasons.insert(0, reason.clone());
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

/// A group that may narrow even without a resolved graph of changed Rust
/// sources, as for previously failed packages and declared data readers.
pub(super) fn automatic_scope<'r>(
    config: &fastgate_workspace::config::Config,
    name: &str,
    run: &'r Run,
) -> Option<(&'r RustBuild, Option<&'r Path>)> {
    let (build, from) = for_sources(run)?;
    (build.features.is_empty() && !config.has_prerequisites(name)).then_some((build, from))
}

/// A resolved source graph covers optional dependencies too. For a featured
/// group only the test selection may shrink, never Cargo's package list.
fn for_sources(run: &Run) -> Option<(&RustBuild, Option<&Path>)> {
    let RunKind::Rust(rust) = &run.kind else {
        return None;
    };
    let build = &rust.build;
    ((build.features.is_empty() || build.packages.len() != 1)
        && build.targets.is_default()
        && !rust.doc_only
        && rust.names.is_empty())
    .then_some((build, run.cwd.as_deref()))
}

/// The runs of the leaves `scopes` narrows, each a copy of the config's run with its scope
/// applied, for a run to use in place of the config's. Each has the build of the whole target as its
/// group, to take its tests from: the one that the run plans for it with other targets, or its own
/// when the build folder already holds that.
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

#[cfg(test)]
mod tests;
