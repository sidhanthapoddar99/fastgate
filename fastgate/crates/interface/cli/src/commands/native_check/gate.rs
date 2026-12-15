//! Execute a native rung inside a verified ladder lease.

mod clippy;
pub(in crate::commands) use clippy::SharedClippy;

use super::{Kind, outcome, pick::Pick, probe, verify_receipt, worker};
use crate::frame::spec::{Failure, Outcome};
use fastgate_queue::Lease;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;

pub(in crate::commands) fn borrowed_rung(
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    scope: (&Lease, &Home, &ProjectId),
    clippy: Option<&mut SharedClippy<'_>>,
    refresh: impl FnOnce() -> Result<(Loaded, Repo, Pick), Failure>,
) -> Result<Outcome, Failure> {
    let no_work = pick.no_work(loaded);
    let observed = probe::Observation::take(loaded, repo, pick, !no_work)?;
    let binding = if pick.kind == Kind::Lint && clippy.is_some() && !no_work {
        observed.binding(loaded, pick, reference).ok()
    } else {
        None
    };
    let shared = if pick.kind == Kind::Typecheck {
        clippy
            .as_deref()
            .map(|clippy| clippy.typecheck(reference, loaded, repo, pick))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let (mut report, fresh) = if no_work {
        (
            outcome(false, reference, loaded, pick, &[], &[]),
            Vec::new(),
        )
    } else {
        let (lease, home, project) = scope;
        let checked = worker::check(
            false, reference, loaded, repo, pick, &observed, lease, home, project, &shared,
        )?;
        (checked.outcome, checked.fresh)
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
    if !shared.is_empty()
        && !clippy
            .as_deref()
            .is_some_and(|clippy| clippy.confirm(reference, &current, &current_repo))
    {
        return Err(probe::drift(
            "the shared Clippy inputs changed while typecheck was running",
        ));
    }

    let mut evidence = observed.finish()?;
    let warning = verify_receipt(&mut evidence.live, loaded)?;
    if warning.is_none()
        && evidence.live.has_window()
        && let Some((binding, clippy)) = binding.zip(clippy)
    {
        clippy.remember(binding, evidence.live, fresh);
    }
    if !shared.is_empty() {
        let aliases = shared
            .iter()
            .map(|unit| (unit.result.name(), unit.source.as_str()))
            .collect::<std::collections::BTreeMap<_, _>>();
        report = report.field("shared_clippy", aliases);
    }
    Ok(report.diagnostics(warning))
}
