//! Resolves project declarations into roots the recorder can classify.

use fast_gate_config::Loaded;
use fast_gate_observe::{External, Policy, forbidden};
use fast_gate_run::session::Observations;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

const IDENTITY_LIMIT: usize = 1024 * 1024;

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
        policy.external.extend(external(name, provider)?);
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

fn external(
    name: &str,
    provider: &fast_gate_config::keys::audit::External,
) -> Result<Vec<External>, String> {
    let root = Path::new(&provider.root);
    if !root.is_absolute() || root == Path::new("/") || forbidden(root) {
        return Err(format!(
            "audit provider `{name}` needs a specific absolute root"
        ));
    }
    let canonical = root
        .canonicalize()
        .map_err(|e| format!("audit provider `{name}`: {e}"))?;
    let file = canonical.join(relative(&provider.identity_file)?);
    let identity = identify(name, &canonical, &file)?;
    // A provider can own a declared symlink alias and the same root's resolved files.
    let mut roots = vec![canonical.clone()];
    if canonical != root {
        roots.push(root.to_owned());
    }
    for alias in &provider.aliases {
        let alias = Path::new(alias);
        let inside = alias.is_absolute()
            && !forbidden(alias)
            && alias
                .canonicalize()
                .is_ok_and(|path| path.starts_with(&canonical) && !forbidden(&path));
        if !inside {
            return Err(format!(
                "audit provider `{name}` has an alias outside its root"
            ));
        }
        if !roots.contains(&alias.to_owned()) {
            roots.push(alias.to_owned());
        }
    }
    Ok(roots
        .into_iter()
        .enumerate()
        .map(|(index, root)| External {
            root,
            provider: if index == 0 {
                name.to_owned()
            } else {
                format!("{name}:alias")
            },
            identity: identity.clone(),
        })
        .collect())
}

fn identify(name: &str, root: &Path, file: &Path) -> Result<String, String> {
    let failure = |e: &dyn std::fmt::Debug| format!("audit provider `{name}`: {e:?}");
    let file = file.canonicalize().map_err(|e| failure(&e))?;
    if forbidden(root) || forbidden(&file) || !file.starts_with(root) {
        return Err(format!(
            "audit provider `{name}` has an identity outside its allowed root"
        ));
    }
    let bytes = fast_gate_home::regular::read(&file, IDENTITY_LIMIT)
        .map_err(|e| failure(&e))?
        .ok_or_else(|| format!("audit provider `{name}` has no identity file"))?;
    Ok(super::digest(&bytes))
}

fn relative(value: &str) -> Result<PathBuf, String> {
    let path = Path::new(value);
    if value.is_empty()
        || !path.components().all(|c| matches!(c, Component::Normal(_)))
        || forbidden(path)
    {
        return Err("an audit path must be a normal, nonsecret relative path".to_owned());
    }
    Ok(path.to_owned())
}
