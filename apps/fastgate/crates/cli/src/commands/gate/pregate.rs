//! Use the foreground gate's exact selection and recipes for eligible idle work.

use super::plan::{Inputs, Mode};
use crate::commands::{native_check, native_check::Kind, pregate::Job, run};
use crate::frame::spec::Failure;
use fastgate_config::{Loaded, global::CacheTree};
use fastgate_git::Repo;
use fastgate_home::{Home, ProjectId};
use fastgate_queue::Lease;
use std::{collections::BTreeSet, path::Path};

pub(in crate::commands) fn jobs(
    loaded: &Loaded,
    repo: &Repo,
    edited: &[String],
) -> Result<Vec<Job>, Failure> {
    if loaded.cache_tree() != CacheTree::On {
        return Ok(Vec::new());
    }
    let inputs = Inputs::select(loaded.clone(), repo.clone(), &Mode::Changed)?;
    let mut jobs = Vec::new();
    for (kind, wrap) in [
        (Kind::Lint, Job::Lint as fn(String) -> Job),
        (Kind::Typecheck, Job::Typecheck),
    ] {
        if let Ok(pick) = inputs.native(kind) {
            jobs.extend(pick.unit_names().map(|name| wrap(name.to_owned())));
        }
    }
    if let Ok(picked) = inputs.tests(&Mode::Changed, false) {
        jobs.extend(
            run::pregate::candidates(loaded, &picked.targets, edited)
                .into_iter()
                .map(Job::Files),
        );
    }
    Ok(jobs)
}

pub(in crate::commands) fn execute(
    home: &Home,
    queue: &fastgate_queue::Queue,
    project: &ProjectId,
    lease: Lease,
    loaded: Loaded,
    repo: Repo,
    job: Job,
) -> Result<(), Failure> {
    let (kind, name) = match job {
        Job::Lint(name) => (Kind::Lint, name),
        Job::Typecheck(name) => (Kind::Typecheck, name),
        Job::Files(job) => {
            return run::pregate::execute(&loaded, home, project, queue, lease, &job);
        }
    };
    let inputs = Inputs::select(loaded, repo, &Mode::Changed)?;
    let mut pick = inputs.native(kind)?;
    if !pick.retain_unit(&name) {
        return Ok(());
    }
    let reload = || reload_pick(&inputs.loaded.root, kind, &name);
    // Idle work never samples a pass already returned by the read-only lookup.
    native_check::borrowed(
        "HEAD",
        &inputs.loaded,
        &inputs.repo,
        &pick,
        (&lease, home, project),
        None,
        Some(&BTreeSet::new()),
        reload,
    )?;
    Ok(())
}

fn reload_pick(
    root: &Path,
    kind: Kind,
    name: &str,
) -> Result<(Loaded, Repo, native_check::pick::Pick), Failure> {
    let loaded = crate::commands::pregate::work::load(root)?;
    let repo = Repo::open(root)?;
    let current = Inputs::select(loaded, repo, &Mode::Changed)?;
    let mut pick = current.native(kind)?;
    pick.retain_unit(name);
    Ok((current.loaded, current.repo, pick))
}
