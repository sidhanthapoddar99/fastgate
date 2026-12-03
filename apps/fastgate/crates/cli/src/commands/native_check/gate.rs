//! Execute a native rung inside a verified ladder lease.

use super::{cache, coverage, outcome, pick::Pick, probe::Observation, settle, worker};
use crate::frame::spec::{Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_git::Repo;
use fastgate_home::{Home, ProjectId};
use fastgate_queue::Lease;

#[allow(clippy::too_many_arguments)]
pub(in crate::commands) fn borrowed(
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    scope: (&Lease, &Home, &ProjectId),
    bypass: Option<&'static str>,
    refresh: impl FnOnce() -> Result<(Loaded, Repo, Pick), Failure>,
) -> Result<Outcome, Failure> {
    let no_work = pick.no_work(loaded);
    let mut observed = Observation::take(loaded, repo, pick, !no_work)?;
    let mut result = if no_work {
        outcome(false, reference, loaded, pick, &[], &[], &[])
            .diagnostics(coverage::uncovered(pick, &[]))
    } else {
        let (lease, home, project) = scope;
        let eligible = !observed.cache_paths.is_empty();
        let bypass = bypass.or_else(|| {
            (!pick.gate_sources.is_empty())
                .then_some("stored native passes do not prove which source files were checked")
        });
        let reuse = bypass.map_or(cache::Reuse::from(eligible), cache::Reuse::Bypassed);
        worker::check(
            false, reference, loaded, repo, pick, &observed, lease, home, project, reuse,
        )?
    };
    let (current, current_repo, current_pick) = refresh()?;
    observed.confirm_pick(
        loaded,
        pick,
        &current,
        &current_repo,
        &current_pick,
        !no_work,
    )?;
    let paths = std::mem::take(&mut observed.cache_paths);
    result = result.diagnostics(settle(&mut observed.finish()?, loaded, repo, &paths)?);
    Ok(result)
}
