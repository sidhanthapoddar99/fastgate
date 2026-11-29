//! Inputs a changed-only plan cannot compare with Git or a prior recorded result.

use fast_gate_config::{LayerKind, Loaded, RunKind};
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
    runners(loaded, &mut inputs);
    if config_unknown(loaded, repo, changes) {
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
fn config_unknown(loaded: &Loaded, repo: &Repo, changes: &Changes) -> bool {
    if loaded
        .project
        .project
        .include
        .iter()
        .any(|glob| glob.value.contains(['*', '?', '[', '{']))
    {
        return true;
    }
    let Ok(tracked) = repo.tracked() else {
        return true;
    };
    let known = |file: &Path| {
        repo_path(&loaded.root, file).is_some_and(|name| {
            tracked
                .binary_search_by(|path| path.as_str().cmp(name))
                .is_ok()
                && !changes.paths.iter().any(|path| path == name)
        })
    };
    !known(&loaded.file)
        || loaded.layers.iter().any(|layer| match layer.kind {
            LayerKind::Reserve => false,
            LayerKind::Global => layer.tree.at(&["defaults"]).is_some(),
            LayerKind::Local | LayerKind::Env | LayerKind::Flags => true,
            LayerKind::Project | LayerKind::Include | LayerKind::Extra => {
                layer.file.as_ref().is_none_or(|file| {
                    !known(file) || file.canonicalize().ok().is_none_or(|real| !known(&real))
                })
            }
        })
}

fn repo_path<'a>(root: &Path, file: &'a Path) -> Option<&'a str> {
    file.strip_prefix(root).ok()?.to_str()
}

fn runners(loaded: &Loaded, inputs: &mut Inputs) {
    let root = loaded
        .root
        .canonicalize()
        .unwrap_or_else(|_| loaded.root.clone());
    for (name, run) in &loaded.config.runs {
        if let Some(cwd) = &run.cwd {
            external(cwd, &root, name, inputs);
        }
        if let RunKind::Nextest(settings) = &run.kind {
            external(Path::new(&settings.manifest), &root, name, inputs);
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
                external(Path::new(&pattern.glob), &root, name, inputs);
            }
        }
    }
}

fn external(path: &Path, root: &Path, target: &str, inputs: &mut Inputs) {
    if path.is_absolute() && !path.starts_with(root) {
        inputs
            .entry(path.display().to_string())
            .or_default()
            .insert(target.to_owned());
    }
}
