//! Execute a native rung inside a verified ladder lease.

mod clippy;
pub(in crate::commands) use clippy::SharedClippy;
use worker::Scoped;

use super::{Kind, outcome, pick::Pick, probe, verify_receipt, worker};
use crate::frame::spec::{Failure, Outcome};
use fastgate_base::started::Mark;
use fastgate_lint::run::CommandBaseline;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::collections::BTreeSet;

/// What a native rung came to.
pub(in crate::commands) enum RungEnd {
    /// Its outcome, and what its units rest on, as it was before the first of them started.
    Done(Box<(Outcome, CommandBaseline)>),
    /// Without a grant: a unit is left to run. Holds those drawn for a verification sample.
    Left(BTreeSet<String>),
}

/// Checks the rung, or without a grant looks whether stored passes answer it. The gate looks at the
/// files right after it, so whether one that its units rest on moved meanwhile is told there.
pub(in crate::commands) fn borrowed_rung(
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    scope: Scoped<'_>,
    clippy: Option<&mut SharedClippy<'_>>,
) -> Result<RungEnd, Failure> {
    let no_work = pick.no_work(loaded);
    let observed = probe::Observation::take(loaded, repo, pick, !no_work)?;
    let mut borrowed = match clippy.as_deref() {
        Some(clippy) if pick.kind == Kind::Typecheck => clippy.typecheck(loaded, repo, pick),
        _ => worker::Borrowed::default(),
    };
    borrowed.ahead = pick.kind == Kind::Lint;
    let (mut report, credited, proved) = if no_work {
        let judged = outcome(
            false,
            reference,
            loaded,
            pick,
            &[],
            &[],
            (&borrowed.credit, &borrowed.unmet_lenders),
        );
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

    let (rests_on, mut evidence) = observed.finish()?;
    verify_receipt(&mut evidence.live, loaded)?;
    if let Some(clippy) = clippy {
        if let Some(proved) = proved.filter(|_| pick.kind == Kind::Lint) {
            clippy.remember((&rests_on, Mark::now()), evidence.live, proved);
        }
        // An exact twin's alias borrows the same lint evidence as a credit does, so either one
        // makes the gate confirm that evidence before it keeps the rung.
        clippy.lent |= credited || aliased;
    }
    let done = (report, rests_on);
    Ok(RungEnd::Done(Box::new(done)))
}
