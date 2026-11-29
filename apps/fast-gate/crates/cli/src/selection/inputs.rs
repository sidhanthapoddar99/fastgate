//! Inputs a changed-only plan cannot compare with Git or a prior recorded result.

use fast_gate_config::{EXTRA_FILE, LOCAL_FILE, LayerKind, Loaded, RunKind};
use fast_gate_git::Repo;
use fast_gate_select::{Changes, SelectionKind, UnverifiedInput};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) type Inputs = BTreeMap<String, BTreeSet<String>>;

pub(crate) fn unverified(loaded: &Loaded, repo: &Repo, changes: &Changes) -> Vec<UnverifiedInput> {
    let mut inputs = Inputs::new();
    for external in &loaded.config.external {
        inputs
            .entry(external.root.display().to_string())
            .or_default()
            .extend(external.targets.iter().cloned());
    }
    let tracked = repo.tracked().ok();
    runners(loaded, tracked.as_deref(), changes, &mut inputs);
    if config_unknown(loaded, tracked.as_deref(), changes) {
        inputs
            .entry(loaded.file.display().to_string())
            .or_default()
            .extend(
                loaded
                    .compiled
                    .model()
                    .targets
                    .iter()
                    .filter_map(|(name, target)| {
                        (target.selection != SelectionKind::OptIn).then(|| name.clone())
                    }),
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
    let known = |file: &Path| unchanged(&loaded.root, file, tracked, changes);
    let member_unknown =
        |file: &Path| !known(file) || file.canonicalize().ok().is_none_or(|real| !known(&real));
    let optional_changed = [LOCAL_FILE, EXTRA_FILE].into_iter().any(|name| {
        let file = loaded.file.with_file_name(name);
        repo_path(&loaded.root, &file)
            .is_some_and(|name| changes.paths.iter().any(|path| path == name))
    });
    optional_changed
        || !known(&loaded.file)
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

fn unchanged(root: &Path, file: &Path, tracked: &[String], changes: &Changes) -> bool {
    repo_path(root, file).is_some_and(|name| {
        git_tracks(name, tracked) && !changes.paths.iter().any(|path| path == name)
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
    for (name, run) in &loaded.config.runs {
        if let Some(cwd) = &run.cwd {
            external(cwd, &root, name, inputs);
        }
        if let RunKind::Nextest(settings) = &run.kind {
            let path = Path::new(&settings.manifest);
            if !accounted_for(path, &settings.manifest_declared, &root, tracked, changes) {
                add(inputs, name, path);
            }
            if let Some(target_dir) = &settings.target_dir {
                external(Path::new(target_dir), &root, name, inputs);
            }
        }
        for step in run
            .needs
            .iter()
            .filter_map(|step| loaded.config.steps.get(step))
        {
            for pattern in &step.inputs {
                let path = Path::new(&pattern.glob);
                if !accounted_for(path, &pattern.declared, &root, tracked, changes) {
                    add(inputs, name, path);
                }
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
    let (Some(resolved), Some(declared)) = (relative(root, resolved), relative(root, declared))
    else {
        return false;
    };
    if resolved.contains(['*', '?', '[', '{']) || !git_tracks(resolved, tracked) {
        return false;
    }
    // Git records a symlink as its own path, including links used as an input directory.
    let links_known = resolved == declared
        || Path::new(declared)
            .ancestors()
            .filter_map(Path::to_str)
            .any(|name| git_tracks(name, tracked));
    links_known
        && !changes.paths.iter().any(|changed| {
            Path::new(resolved).starts_with(changed) || Path::new(declared).starts_with(changed)
        })
}

fn relative<'a>(root: &Path, path: &'a Path) -> Option<&'a str> {
    if path.is_absolute() {
        repo_path(root, path)
    } else {
        path.to_str()
    }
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
