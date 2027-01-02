//! Execute one native rung inside the run's verified lease.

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

/// Checks the rung, or without a grant looks whether stored passes answer it. The run looks at the
/// files right after it, so whether one that its units rest on moved meanwhile is told there.
pub(in crate::commands) fn borrowed_rung(
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    scope: Scoped<'_>,
    clippy: Option<&mut SharedClippy<'_>>,
) -> Result<RungEnd, Failure> {
    let no_work = pick.no_work(loaded);
    let mut observed = probe::Observation::take(loaded, repo, pick, !no_work)?;
    let mut borrowed = match clippy.as_deref() {
        Some(clippy) if pick.kind == Kind::Typecheck => clippy.typecheck(pick),
        _ => worker::Borrowed::default(),
    };
    borrowed.ahead = pick.kind == Kind::Lint;
    let (report, credited, proved) = if no_work {
        let judged = outcome(
            loaded,
            pick,
            &[],
            &[],
            (&borrowed.credit, &borrowed.unmet_lenders),
        );
        (judged.outcome, judged.credited, None)
    } else {
        let mut looked = worker::check(loaded, repo, pick, &observed, scope, &borrowed)?;
        if let worker::Looked::Left(drawn) = &looked
            && scope.lease.is_some()
        {
            observed = probe::Observation::take(loaded, repo, pick, true)?;
            observed.repeated = true;
            let scope = Scoped { drawn, ..scope };
            looked = worker::check(loaded, repo, pick, &observed, scope, &borrowed)?;
        }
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
    let units = || (proved.iter()).flat_map(|(fresh, answered, _)| fresh.iter().chain(answered));
    let read = |path: &str| {
        units()
            .any(|unit| unit.covered_paths().contains(path) || unit.input_witness().contains(path))
    };
    let (rests_on, mut live) = observed.finish((loaded, pick), read)?;
    verify_receipt(&mut live, loaded, false)?;
    if let Some(clippy) = clippy {
        if let Some(proved) = proved.filter(|_| pick.kind == Kind::Lint) {
            clippy.remember((&rests_on, Mark::now()), live, proved);
        }
        // The run confirms the evidence of the lint before it keeps a rung that borrowed it.
        clippy.lent |= credited;
    }
    let done = (report, rests_on);
    Ok(RungEnd::Done(Box::new(done)))
}
