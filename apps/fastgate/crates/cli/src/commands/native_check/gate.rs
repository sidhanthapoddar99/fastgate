//! Execute a native rung inside a verified ladder lease.

mod batch;
pub(in crate::commands) use batch::credited_batch;

use super::{cache, outcome, pick::Pick, probe::Observation, settle, worker};
use crate::frame::spec::{Failure, Outcome};
use fastgate_config::{Loaded, global::CacheTree};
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
    (bypass, landing): (Option<&'static str>, bool),
    gate_samples: Option<
        &std::collections::BTreeMap<String, crate::commands::worktree_cache::Draw>,
    >,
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
        let (access, reuse) = match (bypass, landing, loaded.cache_tree()) {
            (Some(why), _, _) => (cache::Access::Disabled, cache::Reuse::Bypassed(why)),
            (None, true, _) => (cache::Access::Landing, cache::Reuse::Unavailable),
            (None, false, CacheTree::On) => (cache::Access::Tree, cache::Reuse::Unavailable),
            (None, false, CacheTree::Shadow) => (cache::Access::Shadow, cache::Reuse::Unavailable),
            (None, false, CacheTree::Off) if !pick.gate_sources.is_empty() => (
                cache::Access::Disabled,
                cache::Reuse::Bypassed(
                    "stored native passes do not prove which source files were checked",
                ),
            ),
            (None, false, CacheTree::Off) => (
                cache::Access::Ordinary,
                cache::Reuse::from(!observed.cache_paths.is_empty()),
            ),
        };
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
            access,
            gate_samples,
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
    if !scope.0.is_speculative() {
        let paths = std::mem::take(&mut observed.cache_paths);
        let (warnings, _) = settle(&mut observed.finish()?, loaded, repo, &paths)?;
        result = result.diagnostics(warnings);
    }
    Ok(result)
}
