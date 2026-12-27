//! Inputs a changed-only plan cannot compare with Git or a prior recorded result.

use super::unseen::Candidates;
use fastgate_base::fs::link::within;
use fastgate_workspace::config::{Loaded, is_config_file};
use fastgate_workspace::select::{Changes, SelectionKind, UnverifiedInput};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) type Inputs = BTreeMap<String, BTreeSet<String>>;

/// All inputs select the target. The recipe outputs can still be compared
/// before deciding which Rust packages to run.
pub(crate) struct Unverified {
    pub all: Vec<UnverifiedInput>,
    before_recipes: usize,
    pub(crate) wide: Option<Wide>,
}

impl Unverified {
    pub(crate) fn without_recipes(&self) -> &[UnverifiedInput] {
        &self.all[..self.before_recipes]
    }
}

pub(crate) fn unverified_with_tracked(
    loaded: &Loaded,
    tracked: Option<&[String]>,
    changes: &Changes,
    candidates: &Candidates<'_>,
) -> Unverified {
    let mut inputs = Inputs::new();
    runners(loaded, tracked, changes, &mut inputs);
    let mut recipes = Inputs::new();
    let wide = super::counted::add(
        loaded,
        candidates.repo(),
        (changes, tracked),
        &mut inputs,
        Some(&mut recipes),
    );
    config_files(loaded, tracked, changes, &mut inputs);
    let mut all = to_unverified(inputs);
    let before_recipes = all.len();
    all.extend(to_unverified(recipes));
    Unverified {
        all,
        before_recipes,
        wide,
    }
}

/// Inputs triggered by the explicit paths passed to `fastgate plan --explain`, without pulling in
/// unrelated uncommitted or untracked files from the checkout.
pub(crate) fn for_explained(
    loaded: &Loaded,
    repo: Option<&fastgate_workspace::git::Repo>,
    changes: &Changes,
) -> Vec<UnverifiedInput> {
    let mut inputs = Inputs::new();
    if let Some(repo) = repo {
        super::counted::add(loaded, repo, (changes, None), &mut inputs, None);
    } else {
        super::counted::searching(loaded, changes, &mut inputs);
    }
    let files: BTreeSet<String> = changes
        .paths
        .iter()
        .filter(|path| is_config_file(Path::new(path)))
        .cloned()
        .collect();
    add_config_users(loaded, files, false, &mut inputs);
    explained_resources(loaded, changes, &mut inputs);
    to_unverified(inputs)
}

fn to_unverified(inputs: Inputs) -> Vec<UnverifiedInput> {
    inputs
        .into_iter()
        .map(|(label, targets)| UnverifiedInput { label, targets })
        .collect()
}

fn explained_resources(loaded: &Loaded, changes: &Changes, inputs: &mut Inputs) {
    if loaded.project.resource.is_empty() || changes.paths.is_empty() {
        return;
    }
    let changed = fastgate_run::verdict_cache::resource_changes(loaded, &changes.paths);
    if changed.is_empty() {
        return;
    }
    for name in selectable(loaded) {
        for part in loaded.config.execution_names(name) {
            let Some(run) = loaded.config.runs.get(part) else {
                continue;
            };
            for resource in loaded.resource_closure(&run.resources) {
                if let Some(path) = changed.get(&resource) {
                    add(inputs, name, Path::new(path));
                }
            }
        }
    }
}

/// The targets that a change can select.
fn selectable(loaded: &Loaded) -> impl Iterator<Item = &str> {
    let targets = loaded.compiled.model().targets.iter();
    targets
        .filter(|(_, target)| target.selection != SelectionKind::OptIn)
        .map(|(name, _)| name.as_str())
}

/// Each file of the config that changed, or that Git does not hold as it is here, with the targets
/// that it can change. What this run says itself can change every target.
fn config_files(
    loaded: &Loaded,
    tracked: Option<&[String]>,
    changes: &Changes,
    inputs: &mut Inputs,
) {
    let own = |file: &Path| repo_path(&loaded.root, file).map(str::to_owned);
    let unheld = |file: &&Path| {
        file.canonicalize()
            .ok()
            .is_none_or(|resolved| !accounted_for(&resolved, file, &loaded.root, tracked, changes))
    };
    let here = loaded.config_files().filter(unheld).filter_map(own);
    // One that was deleted is no file of the config any more, so only the change still names it.
    let changed = changes.paths.iter();
    let changed = changed.filter(|path| is_config_file(Path::new(path)));
    let run = loaded.is_overridden().then(|| own(&loaded.file)).flatten();
    let known = run.is_some();
    let files: BTreeSet<String> = here.chain(changed.cloned()).chain(run).collect();
    add_config_users(loaded, files, known, inputs);
}

fn add_config_users(loaded: &Loaded, files: BTreeSet<String>, all: bool, inputs: &mut Inputs) {
    for file in files {
        let users = loaded.users_of(Path::new(&file)).filter(|_| !all);
        let users = selectable(loaded)
            .filter(|name| users.as_ref().is_none_or(|users| users.contains(name)))
            .map(str::to_owned);
        inputs.entry(file).or_default().extend(users);
    }
}

fn git_tracks(path: &str, tracked: &[String]) -> bool {
    tracked
        .binary_search_by(|name| name.as_str().cmp(path))
        .is_ok()
}

fn repo_path<'a>(root: &Path, file: &'a Path) -> Option<&'a str> {
    file.strip_prefix(root).ok()?.to_str()
}

fn runners(loaded: &Loaded, tracked: Option<&[String]>, changes: &Changes, inputs: &mut Inputs) {
    let root = loaded
        .root
        .canonicalize()
        .unwrap_or_else(|_| loaded.root.clone());
    for name in loaded.config.runs.keys() {
        for run in loaded
            .config
            .execution_names(name)
            .filter_map(|part| loaded.config.runs.get(part))
        {
            runner(run, &root, name, tracked, changes, inputs);
        }
    }
}

fn runner(
    run: &fastgate_workspace::config::Run,
    root: &Path,
    name: &str,
    tracked: Option<&[String]>,
    changes: &Changes,
    inputs: &mut Inputs,
) {
    if let Some(cwd) = &run.cwd {
        external(cwd, root, name, inputs);
    }
    if let Some(build) = fastgate_lang_rust::cargo::rust_build(&run.kind) {
        let path = Path::new(&build.manifest);
        if !accounted_for(path, &build.manifest_declared, root, tracked, changes) {
            add(inputs, name, path);
        }
        if let Some(target_dir) = &build.target_dir {
            external(Path::new(target_dir), root, name, inputs);
        }
    }
}

fn accounted_for(
    resolved: &Path,
    declared: &Path,
    root: &Path,
    tracked: Option<&[String]>,
    changes: &Changes,
) -> bool {
    let Some(tracked) = tracked else {
        return false;
    };
    let resolved = root.join(resolved);
    let known = |path: &Path| {
        repo_path(root, path)
            .is_some_and(|name| !name.contains(['*', '?', '[', '{']) && git_tracks(name, tracked))
    };
    let touched = |path: &Path| {
        path.strip_prefix(root).ok().is_none_or(|relative| {
            changes
                .paths
                .iter()
                .any(|changed| relative.starts_with(changed))
        })
    };
    // A changed ordinary directory can be the former location of a tracked link.
    let same = |path: &Path, link: bool| !touched(path) && (!link || known(path));
    known(&resolved)
        && !touched(&resolved)
        && within(root, declared, same).as_ref() == Some(&resolved)
}

fn external(path: &Path, root: &Path, target: &str, inputs: &mut Inputs) {
    if path.is_absolute() && !path.starts_with(root) {
        add(inputs, target, path);
    }
}

pub(super) fn add(inputs: &mut Inputs, target: &str, path: &Path) {
    inputs
        .entry(path.display().to_string())
        .or_default()
        .insert(target.to_owned());
}

/// An edit to a recipe input that selects a Rust check spanning packages.
#[derive(Clone, Debug)]
pub(crate) struct Wide {
    pub target: String,
    pub reason: String,
}

impl Wide {
    pub(super) fn recipe(
        loaded: &Loaded,
        changes: &Changes,
        target: &str,
        block: &str,
        path: &str,
    ) -> Option<Self> {
        use fastgate_workspace::config::RunKind;

        if changes.paths.len() != 1 || changes.paths[0] != path || !changes.outside.is_empty() {
            return None;
        }
        let RunKind::Rust(rust) = &loaded.config.runs.get(target)?.kind else {
            return None;
        };
        if rust.build.packages.len() == 1
            || rust.doc_only
            || fastgate_base::forbidden(Path::new(path))
        {
            return None;
        }
        let path = crate::runview::verdict::single_line(path);
        let reason = format!(
            "`{path}` reaches every package in `{target}` through `recipes: [{block}]`. Check which packages need its output"
        );
        Some(Self {
            target: target.to_owned(),
            reason,
        })
    }
}
