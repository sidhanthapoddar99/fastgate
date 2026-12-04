//! Limit speculative execution to the daemon's exact checkout and one verified job.

use super::{Job, fault};
use crate::commands::{gate, load_args, queue, run};
use crate::frame::spec::Failure;
use fastgate_config::{Find, Loaded, PROJECT_FILE};
use fastgate_git::Repo;
use fastgate_home::{Home, ProjectId};
use fastgate_queue::{Lease, launch::Interrupt};
use std::path::Path;

pub(in crate::commands) fn load(root: &Path) -> Result<Loaded, Failure> {
    let (mut options, _) = load_args::process_options()?;
    options.find = Find::File(root.join(PROJECT_FILE));
    let loaded = fastgate_config::load(&options).map_err(Failure)?;
    if loaded.root != root {
        return Err(fault("the speculative checkout has a different project root").into());
    }
    Ok(loaded)
}

pub(super) fn plan(
    root: &Path,
    paths: &[String],
) -> Result<(Loaded, ProjectId, Vec<Job>), Failure> {
    let loaded = load(root)?;
    let repo = Repo::open(root)?;
    let project = crate::runview::project_id_with(&loaded, || Ok(repo.common_dir()?))?;
    let jobs = gate::pregate::jobs(&loaded, &repo, paths)?;
    Ok((loaded, project, jobs))
}

pub(super) fn execute(job: Job) -> Result<(), Failure> {
    let located = fastgate_home::locate()?;
    let home = Home::existing(&located)?
        .ok_or_else(|| fault("the speculative worker has no fastgate home"))?;
    let (mut queue, _) = queue::open_for(&home)?;
    let lease = queue
        .enclosing_for_run(true)?
        .filter(Lease::is_speculative)
        .ok_or_else(|| fault("the idle worker has no verified speculative grant"))?;
    let root = std::env::current_dir().map_err(|why| fault(why.to_string()))?;
    let repo = Repo::open(&root)?;
    if repo.top != root || lease.record().ticket.who.worktree != root {
        return Err(fault("the speculative grant names another checkout").into());
    }
    let active = fastgate_config::load_global(home.root())?.global.pregate;
    if !active.enabled
        || !active
            .checkouts
            .iter()
            .any(|path| path.canonicalize().ok().as_ref() == Some(&root))
    {
        return Err(fault("this checkout is not enabled for idle work").into());
    }
    let _signals = Interrupt::catch().map_err(|why| fault(why.to_string()))?;
    let _checkout = run::ordinary_cache::checkout_lock(&repo.git_dir, true)
        .map_err(|why| fault(format!("the speculative checkout is busy ({why})")))?;
    let loaded = load(&root)?;
    if loaded.cache_tree() != fastgate_config::global::CacheTree::On {
        return Ok(());
    }
    let project = crate::runview::project_id_with(&loaded, || Ok(repo.common_dir()?))?;
    if lease.record().ticket.who.project != project.as_str()
        || lease.record().ticket.who.target != job.name()
    {
        return Err(fault("the speculative grant names another job").into());
    }
    gate::pregate::execute(&home, &queue, &project, lease, loaded, repo, job)
}
