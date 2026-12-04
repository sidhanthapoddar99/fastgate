//! Execute a native rung inside a verified ladder lease.

mod batch;
mod clippy;
pub(in crate::commands) use batch::credited_batch;
pub(in crate::commands) use clippy::EditClippy;

use super::{
    Kind, cache, outcome,
    pick::Pick,
    probe::{self, Observation},
    settle, worker,
};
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
    bypass: Option<&'static str>,
    gate_samples: Option<
        &std::collections::BTreeMap<String, crate::commands::worktree_cache::Draw>,
    >,
    refresh: impl FnOnce() -> Result<(Loaded, Repo, Pick), Failure>,
) -> Result<Outcome, Failure> {
    borrowed_rung(
        reference,
        loaded,
        repo,
        pick,
        scope,
        bypass,
        gate_samples,
        None,
        refresh,
    )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::commands) fn borrowed_rung(
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    scope: (&Lease, &Home, &ProjectId),
    bypass: Option<&'static str>,
    gate_samples: Option<
        &std::collections::BTreeMap<String, crate::commands::worktree_cache::Draw>,
    >,
    clippy: Option<&mut EditClippy<'_>>,
    refresh: impl FnOnce() -> Result<(Loaded, Repo, Pick), Failure>,
) -> Result<Outcome, Failure> {
    let no_work = pick.no_work(loaded);
    let mut observed = Observation::take(loaded, repo, pick, !no_work)?;
    let binding = if pick.kind == Kind::Lint && clippy.is_some() && !no_work {
        observed.binding(loaded, pick, reference).ok()
    } else {
        None
    };
    let shared = if pick.kind == Kind::Typecheck {
        clippy
            .as_deref()
            .map(|clippy| {
                clippy.typecheck(
                    reference,
                    loaded,
                    repo,
                    pick,
                    &scope.0.run().to_string(),
                    bypass.is_some(),
                )
            })
            .unwrap_or_default()
    } else {
        worker::SharedChecks::default()
    };
    let shares_lint = !shared.units.is_empty();
    let confirm = || {
        let (current, current_repo, current_pick) = refresh()?;
        observed.confirm_pick(
            loaded,
            pick,
            &current,
            &current_repo,
            &current_pick,
            !no_work,
        )?;
        if shares_lint
            && !clippy
                .as_deref()
                .is_some_and(|clippy| clippy.confirm(reference, &current, &current_repo))
        {
            return Err(probe::drift(
                "the shared Clippy inputs changed while typecheck was running",
            ));
        }
        Ok(())
    };
    let mut confirm = Some(confirm);
    let mut result = if no_work {
        worker::Checked {
            outcome: outcome(false, reference, loaded, pick, &[], &[], &[]),
            fresh: Vec::new(),
        }
    } else {
        let (lease, home, project) = scope;
        let (access, reuse) = match (bypass, loaded.cache_tree()) {
            (Some(why), _) => (cache::Access::Disabled, cache::Reuse::Bypassed(why)),
            (None, CacheTree::On) => (cache::Access::Tree, cache::Reuse::Unavailable),
            (None, CacheTree::Shadow) => (cache::Access::Shadow, cache::Reuse::Unavailable),
            (None, CacheTree::Off) if !pick.gate_sources.is_empty() => (
                cache::Access::Disabled,
                cache::Reuse::Bypassed(
                    "stored native passes do not prove which source files were checked",
                ),
            ),
            (None, CacheTree::Off) => (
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
            shared,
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
        let mut evidence = observed.finish()?;
        let (warnings, refused) = settle(&mut evidence, loaded, repo, &paths)?;
        result.outcome = result.outcome.diagnostics(warnings);
        if !refused
            && !evidence.live.is_empty()
            && let Some((binding, clippy)) = binding.zip(clippy)
        {
            clippy.remember(binding, evidence.live, result.fresh);
        }
    }
    Ok(result.outcome)
}
