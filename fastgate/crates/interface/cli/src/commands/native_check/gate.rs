//! Execute a native rung inside a verified ladder lease.

mod clippy;
pub(in crate::commands) use clippy::SharedClippy;
use worker::Scoped;

use super::{Kind, outcome, pick::Pick, probe, verify_receipt, worker};
use crate::frame::spec::{Failure, Outcome};
use fastgate_base::started::Mark;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::collections::BTreeSet;

/// What a native rung came to.
pub(in crate::commands) enum RungEnd {
    Done(Box<Outcome>),
    /// Without a grant: a unit is left to run. Holds those drawn for a verification sample.
    Left(BTreeSet<String>),
}

/// Checks the rung, or without a grant looks whether stored passes answer it.
/// `picked` was taken before the gate chose `pick`: unless it is still quiet, the rung chooses
/// again with `refresh`.
pub(in crate::commands) fn borrowed_rung(
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    scope: Scoped<'_>,
    clippy: Option<&mut SharedClippy<'_>>,
    (picked, refresh): (Mark, impl FnOnce() -> Result<(Loaded, Repo, Pick), Failure>),
) -> Result<RungEnd, Failure> {
    let no_work = pick.no_work(loaded);
    let mut looked = Mark::now();
    let observed = probe::Observation::take(loaded, repo, pick, !no_work)?;
    let binding = if pick.kind == Kind::Lint && clippy.is_some() && !no_work {
        clippy::Bound::of(&observed, loaded, pick, reference).ok()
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
        let looked = worker::check(
            false, reference, loaded, repo, pick, &observed, scope, &borrowed,
        )?;
        let checked = match looked {
            worker::Looked::Done(checked) => checked,
            worker::Looked::Left(drawn) => return Ok(RungEnd::Left(drawn)),
        };
        let worker::Checked {
            outcome,
            credited,
            fresh,
            answered,
            stored,
        } = *checked;
        (outcome, credited, Some((fresh, answered, stored)))
    };
    // A look proves the checkout as it was, so the rung looks again only once a process ran
    // since its pick was chosen: one of its own tools, or an earlier rung's.
    let current = if !picked.quiet() {
        looked = Mark::now();
        let (current, current_repo, current_pick) = refresh()?;
        observed.confirm_pick(
            loaded,
            pick,
            &current,
            &current_repo,
            &current_pick,
            !no_work,
        )?;
        Some((current, current_repo))
    } else {
        None
    };
    let (now, now_repo) = current
        .as_ref()
        .map_or((loaded, repo), |(current, repo)| (current, repo));
    if (!borrowed.aliases.is_empty() || credited)
        && let Some(clippy) = clippy.as_deref()
    {
        clippy.confirm(reference, now, now_repo).map_err(|why| {
            probe::drift(format!(
                "the lint Clippy inputs that typecheck used changed while typecheck was running: \
                 {why}"
            ))
        })?;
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
            clippy.remember((binding, looked), evidence.live, proved);
        }
        // An exact twin's alias borrows the same lint evidence as a credit does, so either one
        // makes the gate confirm that evidence again after the rung's command units.
        clippy.lent |= credited || aliased;
    }
    Ok(RungEnd::Done(Box::new(report)))
}
