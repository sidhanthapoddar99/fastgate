//! Execute a native rung inside a verified ladder lease.

use super::{Kind, cache, outcome, pick::Pick, probe::Observation, settle, worker};
use crate::frame::spec::{Failure, Outcome};
use fast_gate_config::Loaded;
use fast_gate_git::Repo;
use fast_gate_home::{Home, ProjectId};
use fast_gate_queue::Lease;

#[allow(clippy::too_many_arguments)]
pub(in crate::commands) fn borrowed(
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    scope: (&Lease, &Home, &ProjectId),
    reuse: bool,
    refresh: impl FnOnce() -> Result<(Loaded, Repo, Pick), Failure>,
) -> Result<Outcome, Failure> {
    let no_work = pick.no_work(loaded);
    let mut observed = Observation::take(loaded, repo, pick, !no_work)?;
    let mut result = if no_work {
        outcome(false, reference, loaded, pick, &[], &[], &[])
    } else {
        let (lease, home, project) = scope;
        let enabled = reuse
            && pick.kind == Kind::Typecheck
            && pick
                .units
                .iter()
                .any(|unit| cache::declared(loaded, &unit.name));
        worker::check(
            false, reference, loaded, repo, pick, &observed, lease, home, project, enabled,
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
