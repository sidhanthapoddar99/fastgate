//! Resolves project declarations into roots the recorder can classify.

use fast_gate_config::Loaded;
use fast_gate_observe::{Policy, forbidden};
use fast_gate_run::session::Observations;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

pub(super) fn for_run(
    loaded: &Loaded,
    repo: &fast_gate_git::Repo,
    names: &[String],
    audit: bool,
) -> Result<Option<Observations>, String> {
    let targets = targets(loaded, names, audit);
    if targets.is_empty() {
        return Ok(None);
    }
    let policy = resolve(loaded, repo)?;
    Ok(Some(Observations {
        policy,
        targets,
        audit,
    }))
}

fn targets(
    loaded: &Loaded,
    names: &[String],
    audit: bool,
) -> BTreeMap<String, Option<Vec<String>>> {
    let mut targets = BTreeMap::new();
    for name in names {
        let value = &loaded.project.target[name].value.audit;
        if audit || value.strict && value.environment.is_some() {
            targets.insert(name.clone(), value.environment.clone());
        }
        if audit
            && let Some(fast_gate_config::RunKind::Parts(parts)) =
                loaded.config.runs.get(name).map(|run| &run.kind)
        {
            for part in parts {
                let value = &loaded.project.target[part].value.audit;
                targets.insert(part.clone(), value.environment.clone());
            }
        }
    }
    targets
}

pub(crate) fn resolve(loaded: &Loaded, repo: &fast_gate_git::Repo) -> Result<Policy, String> {
    let root = loaded.root.canonicalize().map_err(|e| e.to_string())?;
    let mut policy = Policy::project(root);
    policy.git_dirs.push(repo.git_dir.clone());
    policy
        .git_dirs
        .push(repo.common_dir().map_err(|d| d.cause)?);
    for (name, provider) in &loaded.project.audit.external {
        policy
            .external
            .extend(super::providers::resolve(name, provider)?);
    }
    let mut roots = BTreeSet::new();
    let mut names = BTreeSet::new();
    if !policy
        .external
        .iter()
        .all(|provider| roots.insert(&provider.root) && names.insert(&provider.provider))
    {
        return Err("audit provider roots and alias identities must be distinct".into());
    }
    for (root, producer) in &loaded.project.audit.derived {
        let root = relative(root)?;
        let step = loaded.project.step.get(producer).ok_or_else(|| {
            format!(
                "audit derived root {} names an unknown step `{producer}`",
                root.display()
            )
        })?;
        if step.value.outputs.is_empty() {
            return Err(format!(
                "audit derived producer `{producer}` declares no step outputs"
            ));
        }
        policy.derived.insert(root, producer.clone());
    }
    Ok(policy)
}

pub(super) fn relative(value: &str) -> Result<PathBuf, String> {
    let path = Path::new(value);
    if value.is_empty()
        || !path.components().all(|c| matches!(c, Component::Normal(_)))
        || forbidden(path)
    {
        return Err("an audit path must be a normal, nonsecret relative path".to_owned());
    }
    Ok(path.to_owned())
}
