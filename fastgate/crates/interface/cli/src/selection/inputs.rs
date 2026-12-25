//! Inputs a changed-only plan cannot compare with Git or a prior recorded result.

use super::unseen::Candidates;
use fastgate_base::fs::link::within;
use fastgate_workspace::config::{EXTRA_FILE, LOCAL_FILE, LayerKind, Loaded};
use fastgate_workspace::select::{Changes, Pattern, SelectionKind, UnverifiedInput};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) type Inputs = BTreeMap<String, BTreeSet<String>>;

pub(crate) fn unverified_with_tracked(
    loaded: &Loaded,
    tracked: Option<&[String]>,
    changes: &Changes,
    candidates: &Candidates<'_>,
    base: Option<&str>,
) -> Vec<UnverifiedInput> {
    let new_form = loaded.written().is_some();
    let bindings = base
        .filter(|_| !new_form)
        .and_then(|base| super::resources::bindings(loaded, candidates.repo(), base, changes))
        .unwrap_or_default();
    let mut inputs = Inputs::new();
    for external in &loaded.config.external {
        let consumers = loaded.config.model.targets.keys().filter(|name| {
            loaded
                .config
                .execution_names(name)
                .any(|part| external.targets.contains(part))
        });
        inputs
            .entry(external.root.display().to_string())
            .or_default()
            .extend(consumers.cloned());
    }
    runners(loaded, tracked, changes, candidates, &mut inputs);
    super::counted::add(loaded, candidates.repo(), (changes, tracked), &mut inputs);
    if new_form {
        config_files(loaded, tracked, changes, &mut inputs);
    } else if config_unknown(loaded, tracked, changes, &bindings) {
        let label = loaded.file.display().to_string();
        inputs
            .entry(label)
            .or_default()
            .extend(selectable(loaded).map(str::to_owned));
    }
    for (path, owners) in bindings {
        inputs.entry(path).or_default().extend(owners);
    }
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
    let changed = changed.filter(|path| loaded.folder_declares(Path::new(path)).unwrap_or(true));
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

/// Only unchanged tracked config with fixed membership is known from Git. The effective config
/// otherwise depends on input this checkout and process supplied, which has no prior receipt yet.
fn config_unknown(
    loaded: &Loaded,
    tracked: Option<&[String]>,
    changes: &Changes,
    bindings: &Inputs,
) -> bool {
    if loaded
        .project
        .general
        .include
        .iter()
        .any(|glob| glob.value.contains(['*', '?', '[', '{']))
    {
        return true;
    }
    let Some(tracked) = tracked else {
        return true;
    };
    let member_unknown = |file: &Path| {
        if (!loaded.project.resource.is_empty() && loaded.resource_file(file))
            || (!bindings.is_empty()
                && repo_path(&loaded.root, file).is_some_and(|p| bindings.contains_key(p)))
        {
            return false;
        }
        file.canonicalize().ok().is_none_or(|resolved| {
            !accounted_for(&resolved, file, &loaded.root, Some(tracked), changes)
        })
    };
    let optional_changed = [LOCAL_FILE, EXTRA_FILE].into_iter().any(|name| {
        let file = loaded.file.with_file_name(name);
        repo_path(&loaded.root, &file)
            .is_some_and(|name| changes.paths.iter().any(|path| path == name))
    });
    // One that was deleted is no include any more, so only the change still names it.
    let folder_changed = || {
        let names = |path: &String| {
            !(bindings.contains_key(path)
                || path.starts_with(".fastgate/resources/")
                    && loaded.resource_file(&loaded.root.join(path)))
                && loaded.folder_declares(Path::new(path)).unwrap_or(true)
        };
        changes.paths.iter().any(names)
    };
    optional_changed
        || folder_changed()
        || member_unknown(&loaded.file)
        || loaded.includes.iter().any(|file| member_unknown(file))
        || loaded.layers.iter().any(|layer| match layer.kind {
            LayerKind::Reserve => false,
            LayerKind::Global => layer.tree.at(&["defaults"]).is_some(),
            LayerKind::Local | LayerKind::Env | LayerKind::Flags => true,
            LayerKind::Include => false,
            LayerKind::Project | LayerKind::Extra => {
                layer.file.as_deref().is_none_or(member_unknown)
            }
        })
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
