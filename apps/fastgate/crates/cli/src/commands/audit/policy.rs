//! Resolves project declarations into roots the recorder can classify.

use fastgate_config::Loaded;
use fastgate_observe::{Policy, forbidden, probe};
use fastgate_run::session::Observations;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    time::Instant,
};

pub(super) fn for_run(
    loaded: &Loaded,
    repo: &fastgate_git::Repo,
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
        result_cache: false,
        narrow: false,
        stable_temp_home: None,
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
            && let Some(fastgate_config::RunKind::Parts(parts)) =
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

pub(crate) fn resolve(loaded: &Loaded, repo: &fastgate_git::Repo) -> Result<Policy, String> {
    let (loaded, repo) = (loaded.clone(), repo.clone());
    let until = probe::deadline(None);
    verify_providers(until, move || resolve_in_probe(&loaded, &repo, until))
}

fn verify_providers(
    until: Instant,
    provider: impl FnOnce() -> Result<Policy, String> + Send + 'static,
) -> Result<Policy, String> {
    probe::within(until, provider)
        .map_err(|why| super::verification::fault("provider verification", &why))?
}

pub(super) fn resolve_in_probe(
    loaded: &Loaded,
    repo: &fastgate_git::Repo,
    until: Instant,
) -> Result<Policy, String> {
    let root = loaded.root.canonicalize().map_err(|e| e.to_string())?;
    let mut policy = Policy::project(root);
    policy.git_dirs.push(repo.git_dir.clone());
    policy
        .git_dirs
        .push(repo.common_dir().map_err(|d| d.cause)?);
    for (name, provider) in &loaded.project.audit.external {
        probe::remaining(until)
            .map_err(|why| super::verification::fault("provider verification", &why))?;
        policy
            .external
            .extend(super::providers::resolve(name, provider, until)?);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn stalled_provider_verification_reports_its_deadline() {
        let (release, blocked) = mpsc::channel::<()>();
        let (started, entered) = mpsc::channel();
        let start = Instant::now();
        let result = verify_providers(start + Duration::from_millis(100), move || {
            started.send(()).unwrap();
            let _ = blocked.recv_timeout(Duration::from_secs(3));
            Ok(Policy::project("/fixture".into()))
        });
        drop(release);
        entered
            .recv_timeout(Duration::from_secs(3))
            .expect("provider started");
        assert_eq!(result.unwrap_err(), "audit provider verification timed out");
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
