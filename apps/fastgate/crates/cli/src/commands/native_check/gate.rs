//! Execute a native rung inside a verified ladder lease.

use super::{cache, outcome, pick::Pick, probe::Observation, settle, worker};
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
    let confirm = || {
        let (current, current_repo, current_pick) = refresh()?;
        observed.confirm_pick(
            loaded,
            pick,
            &current,
            &current_repo,
            &current_pick,
            !no_work,
        )
    };
    let mut confirm = Some(confirm);
    let mut result = if no_work {
        outcome(false, reference, loaded, pick, &[], &[], &[])
    } else {
        let (lease, home, project) = scope;
        let tree =
            bypass.is_none() && loaded.cache_tree() == fastgate_config::global::CacheTree::Shadow;
        let eligible = !tree && !observed.cache_paths.is_empty();
        let bypass = bypass.or_else(|| {
            (!pick.gate_sources.is_empty())
                .then_some("stored native passes do not prove which source files were checked")
        });
        let reuse = bypass.map_or(cache::Reuse::from(eligible), cache::Reuse::Bypassed);
        worker::check(
            false,
            reference,
            loaded,
            repo,
            pick,
            &observed,
            lease,
            home,
            project,
            reuse,
            tree,
            || {
                confirm
                    .take()
                    .expect("the lane confirms its selection once")()
            },
        )?
    };
    if let Some(confirm) = confirm {
        confirm()?;
    }
    let paths = std::mem::take(&mut observed.cache_paths);
    let (warnings, _) = settle(&mut observed.finish()?, loaded, repo, &paths)?;
    result = result.diagnostics(warnings);
    Ok(result)
}
