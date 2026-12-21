//! Execute a native rung inside a verified ladder lease.

mod clippy;
pub(in crate::commands) use clippy::SharedClippy;

use super::{Kind, outcome, pick::Pick, probe, verify_receipt, worker};
use crate::frame::spec::{Failure, Outcome};
use fastgate_queue::Lease;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;

/// The rung's outcome, and whether it started a tool, which may change a file a later rung reads.
pub(in crate::commands) fn borrowed_rung(
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    scope: (&Lease, &Home, &ProjectId),
    clippy: Option<&mut SharedClippy<'_>>,
    refresh: impl FnOnce() -> Result<(Loaded, Repo, Pick), Failure>,
) -> Result<(Outcome, bool), Failure> {
    let no_work = pick.no_work(loaded);
    let observed = probe::Observation::take(loaded, repo, pick, !no_work)?;
    let binding = if pick.kind == Kind::Lint && clippy.is_some() && !no_work {
        observed.binding(loaded, pick, reference).ok()
    } else {
        None
    };
    let borrowed = match clippy.as_deref() {
        Some(clippy) if pick.kind == Kind::Typecheck => {
            clippy.typecheck(reference, loaded, repo, pick)
        }
        _ => worker::Borrowed::default(),
    };
    let (mut report, credited, proved) = if no_work {
        let judged = outcome(false, reference, loaded, pick, &[], &[], &borrowed.credit);
        (judged.outcome, judged.credited, None)
    } else {
        let (lease, home, project) = scope;
        let checked = worker::check(
            false, reference, loaded, repo, pick, &observed, lease, home, project, &borrowed,
        )?;
        let worker::Checked {
            outcome,
            credited,
            fresh,
            answered,
            stored,
        } = checked;
        (outcome, credited, Some((fresh, answered, stored)))
    };
    // A look proves the checkout as it was, so the rung looks again only after its tools ran.
    let ran = proved
        .as_ref()
        .is_some_and(|(fresh, _, _)| !fresh.is_empty());
    if ran && let Some(clippy) = clippy.as_deref() {
        clippy.ran();
    }
    let current = if ran || clippy.as_deref().is_some_and(SharedClippy::moved) {
        Some(refresh()?)
    } else {
        None
    };
    if ran && let Some((current, current_repo, current_pick)) = &current {
        observed.confirm_pick(loaded, pick, current, current_repo, current_pick, !no_work)?;
    }
    let (now, now_repo) = current
        .as_ref()
        .map_or((loaded, repo), |(current, repo, _)| (current, repo));
    if (!borrowed.aliases.is_empty() || credited)
        && !clippy
            .as_deref()
            .is_some_and(|clippy| clippy.confirm(reference, now, now_repo))
    {
        return Err(probe::drift(
            "the lint Clippy inputs that typecheck used changed while typecheck was running",
        ));
    }
    // The shared units borrow the lint rung's evidence, so they are named before it can change.
    let aliased = !borrowed.aliases.is_empty();
    if aliased {
        let aliases = borrowed
            .aliases
            .iter()
            .map(|unit| (unit.name.as_str(), unit.original.name()))
            .collect::<std::collections::BTreeMap<_, _>>();
        report = report.field("shared_clippy", aliases);
    }

    let mut evidence = observed.finish()?;
    verify_receipt(&mut evidence.live, loaded)?;
    if let Some(clippy) = clippy {
        if let Some((binding, proved)) = binding.zip(proved) {
            clippy.remember(binding, evidence.live, proved);
        }
        // An exact twin's alias borrows the same lint evidence as a credit does, so either one
        // makes the gate confirm that evidence again after the rung's command units.
        clippy.lent |= credited || aliased;
    }
    Ok((report, ran))
}
