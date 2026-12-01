//! Inputs a changed-only plan cannot compare with Git or a prior recorded result.

use fast_gate_config::{EXTRA_FILE, LOCAL_FILE, LayerKind, Loaded, RunKind};
use fast_gate_git::Repo;
use fast_gate_select::{Changes, SelectionKind, UnverifiedInput};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(super) type Inputs = BTreeMap<String, BTreeSet<String>>;

pub(crate) fn unverified(loaded: &Loaded, repo: &Repo, changes: &Changes) -> Vec<UnverifiedInput> {
    let tracked = repo.tracked().ok();
    unverified_with_tracked(loaded, tracked.as_deref(), changes)
}

pub(crate) fn unverified_with_tracked(
    loaded: &Loaded,
    tracked: Option<&[String]>,
    changes: &Changes,
) -> Vec<UnverifiedInput> {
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
    runners(loaded, tracked, changes, &mut inputs);
    if config_unknown(loaded, tracked, changes) {
        inputs
            .entry(loaded.file.display().to_string())
            .or_default()
            .extend(
                loaded
                    .compiled
                    .model()
                    .targets
                    .iter()
                    .filter(|(_, target)| target.selection != SelectionKind::OptIn)
                    .map(|(name, _)| name.clone()),
            );
    }
    inputs
        .into_iter()
        .map(|(label, targets)| UnverifiedInput { label, targets })
        .collect()
}

/// Only unchanged tracked config with fixed membership is known from Git. The effective config
/// otherwise depends on input this checkout and process supplied, which has no prior receipt yet.
fn config_unknown(loaded: &Loaded, tracked: Option<&[String]>, changes: &Changes) -> bool {
    if loaded
        .project
        .project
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
        file.canonicalize().ok().is_none_or(|resolved| {
            !accounted_for(&resolved, file, &loaded.root, Some(tracked), changes)
        })
    };
    let optional_changed = [LOCAL_FILE, EXTRA_FILE].into_iter().any(|name| {
        let file = loaded.file.with_file_name(name);
        repo_path(&loaded.root, &file)
            .is_some_and(|name| changes.paths.iter().any(|path| path == name))
    });
    optional_changed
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
            runner(loaded, run, &root, name, tracked, changes, inputs);
        }
    }
}

fn runner(
    loaded: &Loaded,
    run: &fast_gate_config::Run,
    root: &Path,
    name: &str,
    tracked: Option<&[String]>,
    changes: &Changes,
    inputs: &mut Inputs,
) {
    if let Some(cwd) = &run.cwd {
        external(cwd, root, name, inputs);
    }
    let rust = match &run.kind {
        RunKind::Nextest(settings) => Some((
            &settings.build.manifest,
            &settings.build.manifest_declared,
            &settings.build.target_dir,
        )),
        RunKind::CargoTest(settings) => Some((
            &settings.build.manifest,
            &settings.build.manifest_declared,
            &settings.build.target_dir,
        )),
        RunKind::Command { .. } | RunKind::Go(_) | RunKind::Parts(_) => None,
    };
    if let Some((manifest, declared, target_dir)) = rust {
        let path = Path::new(manifest);
        if !accounted_for(path, declared, root, tracked, changes) {
            add(inputs, name, path);
        }
        if let Some(target_dir) = target_dir {
            external(Path::new(target_dir), root, name, inputs);
        }
    }
    for step in run
        .needs
        .iter()
        .filter_map(|step| loaded.config.steps.get(step))
    {
        for pattern in &step.inputs {
            let path = Path::new(&pattern.glob);
            if !accounted_for(path, &pattern.declared, root, tracked, changes) {
                add(inputs, name, path);
            }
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
    known(&resolved)
        && !touched(&resolved)
        && walk_links(root, declared, known, touched).as_ref() == Some(&resolved)
}

/// Check each component in order, even those a later parent component takes off the path.
/// A changed ordinary directory can be the former location of a tracked link.
fn walk_links(
    root: &Path,
    declared: &Path,
    known: impl Fn(&Path) -> bool,
    touched: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let mut pending: VecDeque<_> = components(declared.strip_prefix(root).ok()?).collect();
    let mut at = root.to_path_buf();
    let mut hops = 0;
    while let Some(next) = pending.pop_front() {
        if next == ".." {
            if at == root || !at.pop() {
                return None;
            }
            continue;
        }
        at.push(next);
        if touched(&at) {
            return None;
        }
        if !at.symlink_metadata().ok()?.is_symlink() {
            continue;
        }
        hops += 1;
        if hops > 40 || !known(&at) {
            return None;
        }
        let target = at.read_link().ok()?;
        at.pop();
        let rest = if target.is_absolute() {
            at = root.to_path_buf();
            target.strip_prefix(root).ok()?
        } else {
            &target
        };
        for part in components(rest).rev() {
            pending.push_front(part);
        }
    }
    Some(at)
}

fn components(path: &Path) -> impl DoubleEndedIterator<Item = OsString> + '_ {
    path.components()
        .filter(|part| !matches!(part, std::path::Component::CurDir))
        .map(|part| part.as_os_str().to_owned())
}

fn external(path: &Path, root: &Path, target: &str, inputs: &mut Inputs) {
    if path.is_absolute() && !path.starts_with(root) {
        add(inputs, target, path);
    }
}

fn add(inputs: &mut Inputs, target: &str, path: &Path) {
    inputs
        .entry(path.display().to_string())
        .or_default()
        .insert(target.to_owned());
}
