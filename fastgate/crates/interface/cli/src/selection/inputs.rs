//! Inputs a changed-only plan cannot compare with Git or a prior recorded result.

use super::unseen::Candidates;
use fastgate_base::fs::link::within;
use fastgate_workspace::config::{Loaded, is_config_file};
use fastgate_workspace::select::{Changes, Pattern, SelectionKind, UnverifiedInput};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) type Inputs = BTreeMap<String, BTreeSet<String>>;

pub(crate) fn unverified_with_tracked(
    loaded: &Loaded,
    tracked: Option<&[String]>,
    changes: &Changes,
    candidates: &Candidates<'_>,
) -> Vec<UnverifiedInput> {
    let mut inputs = Inputs::new();
    runners(loaded, tracked, changes, candidates, &mut inputs);
    super::counted::add(loaded, candidates.repo(), (changes, tracked), &mut inputs);
    config_files(loaded, tracked, changes, &mut inputs);
    inputs
        .into_iter()
        .map(|(label, targets)| UnverifiedInput { label, targets })
        .collect()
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
    for file in files {
        let users = loaded.users_of(Path::new(&file)).filter(|_| !known);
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

fn runners(
    loaded: &Loaded,
    tracked: Option<&[String]>,
    changes: &Changes,
    candidates: &Candidates<'_>,
    inputs: &mut Inputs,
) {
    let root = loaded
        .root
        .canonicalize()
        .unwrap_or_else(|_| loaded.root.clone());
    let mut steps = BTreeMap::new();
    for name in loaded.config.runs.keys() {
        for run in loaded
            .config
            .execution_names(name)
            .filter_map(|part| loaded.config.runs.get(part))
        {
            runner(run, &root, name, tracked, changes, inputs);
            for step in &run.needs {
                let unverified = steps.entry(step).or_insert_with(|| {
                    loaded.config.steps[step]
                        .inputs
                        .iter()
                        .filter(|input| !step_unchanged(input, &root, tracked, changes, candidates))
                        .collect::<Vec<_>>()
                });
                for input in unverified {
                    add(inputs, name, Path::new(&input.glob));
                }
            }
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

/// Git lists files rather than their parent directories. The configured
/// spelling must still lead to the same subtree, with no unverified aliases.
fn step_unchanged(
    input: &fastgate_workspace::config::StepPath,
    root: &Path,
    tracked: Option<&[String]>,
    changes: &Changes,
    candidates: &Candidates<'_>,
) -> bool {
    let path = Path::new(&input.glob);
    let glob = input.glob.contains(['*', '?', '[', '{']);
    if !glob && !input.declared.is_dir() {
        return accounted_for(path, &input.declared, root, tracked, changes);
    }
    if tracked.is_none()
        || path.is_absolute()
        || input.declared.strip_prefix(root).ok() != Some(path)
    {
        return false;
    }
    let reads = [Pattern {
        glob: input.glob.clone(),
        source: input.source.clone(),
    }];
    let possible_link = |p: &Path| !root.join(p).symlink_metadata().is_ok_and(|m| m.is_file());
    candidates.step_entries().is_some_and(|entries| {
        !fastgate_cache::declared::may_read_paths(&reads, &changes.paths, entries, possible_link)
    })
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
