//! The packages of a Rust target that a change reaches, for a run that builds only those.

use super::catalog::Catalog;
use super::graph::{Graph, Scoped, Selects};
use super::{ChangedPath, all_paths, cargo_input, readers};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{DataReaders, Loaded, Run, RunKind, RustBuild, RustScope};
use fastgate_workspace::select::{
    Changes, Plan, Planned, Reason, SelectionKind, UnverifiedInput, Why,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub type Scopes = BTreeMap<String, RustScope>;

/// `plan` with the targets the changes reach through Cargo, and the scope of each Rust target that
/// runs only some of its packages. A change that holds a file Cargo knows nothing of narrows only
/// a target that says who reads such files, and one that an `unverified` input may change runs
/// whole. `Err` when what it says does not fit the `tracked` files or Cargo's workspace, because the
/// readers of a moved file would then be left out.
pub fn scope_changed(
    loaded: &Loaded,
    changes: &Changes,
    outside: &Path,
    (tracked, unverified): (Option<&[String]>, &[UnverifiedInput]),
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
    // What a rule ignores and no target reads reached none, so nobody is asked for its readers.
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
    for candidate in candidates {
        let name = candidate.name;
        if let Some(path) = database_path(&plan, name) {
            explain(loaded, &mut plan, name, &[every(&path, DATABASE)]);
            continue;
        }
        let scoped = candidate.scoped(&mut catalog, &plan, (changes, tracked))?;
        explain(loaded, &mut plan, name, &scoped.reasons);
        scopes.extend(scoped.scope.map(|scope| (name.clone(), scope)));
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
    /// The changed files that count for it and that Cargo knows nothing of.
    data: Vec<&'c ChangedPath<'c>>,
}

/// Each Rust target that can say which of its packages the change reaches, `data` included. A file
/// that counts for other targets alone does not keep it whole.
fn candidates<'c>(
    loaded: &'c Loaded,
    plan: &Plan,
    data: &'c [ChangedPath<'c>],
) -> Vec<Candidate<'c>> {
    let candidate = |(name, run): (&'c String, &'c Run)| {
        let (build, from) = automatic_scope(&loaded.config, name, run)?;
        let data = data.iter().filter(|file| counts(plan, name, file.name));
        let candidate = Candidate {
            name,
            build,
            from,
            readers: data_readers(run),
            data: data.collect(),
        };
        (candidate.data.is_empty() || candidate.readers.is_some()).then_some(candidate)
    };
    loaded.config.runs.iter().filter_map(candidate).collect()
}

impl Candidate<'_> {
    /// What the target runs. All of it where Cargo gives no graph.
    fn scoped(
        &self,
        catalog: &mut Catalog<'_>,
        plan: &Plan,
        (changes, tracked): (&Changes, Option<&[String]>),
    ) -> Result<Scoped, Vec<Diagnostic>> {
        let build = self.build;
        let defaults = build.packages.is_empty();
        let (graph, manifest) = catalog.for_manifest(&build.manifest_declared, self.from, defaults);
        let Some(graph) = graph else {
            return Ok(Scoped::default());
        };
        let target = Selects {
            manifest: &manifest,
            packages: &build.packages,
            counts: &|path| counts(plan, self.name, path),
        };
        match self.readers.filter(|_| !self.data.is_empty()) {
            None => Ok(Scoped {
                scope: graph.scope(target),
                reasons: Vec::new(),
            }),
            Some(readers) => said(graph, target, changes, &self.data, readers, tracked),
        }
    }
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

const DATABASE: &str =
    "it builds or serves the test database that every case of the target runs on";

/// A changed path that builds or serves the target's test database, as selection found it. Any
/// case of any package may read the database, so the change narrows the target to no package.
fn database_path(plan: &Plan, target: &str) -> Option<String> {
    let names = |path: &&fastgate_workspace::select::PathTrace| {
        path.databases.iter().any(|(name, ..)| name == target)
    };
    plan.paths.iter().find(names).map(|path| path.path.clone())
}

/// What a target runs when `readers` says who reads its `data` files.
fn said(
    graph: &Graph,
    target: Selects<'_>,
    changes: &Changes,
    data: &[&ChangedPath<'_>],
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
    let beyond = |file: &&&ChangedPath<'_>| changes.paths.iter().all(|path| path != file.name);
    Ok(if let Some(file) = data.iter().find(beyond) {
        Scoped::every(file.name, "it is outside the project's folder")
    } else if let Some(path) = readers::drawn(data) {
        Scoped::every(path, readers::DRAWN)
    } else {
        graph.scope_with_data(target, data, readers)
    })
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

/// The build of a target that a run over a change may narrow, and the folder it starts in, or
/// `None` for one that always runs whole.
///
/// What would mean something else for fewer packages keeps the target whole: Cargo reads features
/// and test programs relative to the packages of the call, a filter may leave a package without a
/// test, and nobody knows which package reads what a step makes. The folder, the variables and the
/// command before Cargo are the same for a part and for the whole, so they do not.
pub(super) fn automatic_scope<'r>(
    config: &fastgate_workspace::config::Config,
    name: &str,
    run: &'r Run,
) -> Option<(&'r RustBuild, Option<&'r Path>)> {
    let RunKind::Rust(rust) = &run.kind else {
        return None;
    };
    let build = &rust.build;
    (build.features.is_empty()
        && build.targets.is_default()
        && !rust.doc_only
        && rust.filter.is_none()
        && rust.names.is_empty()
        && !config.has_prerequisites(name))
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
mod tests {
    use super::automatic_scope;
    use fastgate_workspace::config::{Find, LoadOptions, load};
    use std::fs;

    #[test]
    fn a_rust_target_with_a_recipe_has_no_automatic_scope() {
        let dir = tempfile::tempdir().expect("tempdir");
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        };
        write(
            "Cargo.toml",
            "[package]\nname = 'demo'\nversion = '0.1.0'\nedition = '2024'\n",
        );
        write("src/lib.rs", "");
        write(".fastgate/fastgate.yaml", "");
        write(".fastgate/recipes/gen.yaml", "run: ['true']\nreads: []\n");
        write(
            ".fastgate/boundaries/rust.yaml",
            "paths: ['**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n\
             test:\n  stepped: { recipes: [gen] }\n  plain: {}\n",
        );
        let loaded = load(&LoadOptions::files_only(Find::Upward(
            dir.path().to_path_buf(),
        )))
        .expect("config loads");
        let stepped = &loaded.config.runs["rust.stepped"];
        let plain = &loaded.config.runs["rust.plain"];
        assert!(automatic_scope(&loaded.config, "rust.stepped", stepped).is_none());
        assert!(automatic_scope(&loaded.config, "rust.plain", plain).is_some());
    }
}
