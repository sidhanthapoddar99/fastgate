//! Reconcile an intentionally short nextest run with the target's inventory.

use super::Attempt;
use crate::Reported;
use crate::contract::{Filter, Listing, RunCtx};
use crate::session::NativeStop;
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeSet;

pub(super) fn observe(
    ctx: &RunCtx<'_>,
    attempt: &Attempt,
    inventory: Listing,
    filter: Option<&Filter>,
    faults: &mut Vec<Diagnostic>,
) -> (Listing, NativeStop) {
    let first = attempt
        .report
        .rows()
        .and_then(|rows| attempt.stream.first_failed_case(rows));
    let mut stop = NativeStop {
        first,
        remaining: None,
    };
    let Listing::Cases(cases) = inventory else {
        return (missing_inventory(ctx.target, inventory), stop);
    };
    if stop
        .first
        .as_ref()
        .is_none_or(|id| !cases.contains(id) || filter.is_some_and(|filter| !filter.matches(id)))
    {
        faults.push(Diagnostic::error(
            &code::REPORT_DISAGREES,
            format!(
                "target `{}`: the first failing case could not be identified",
                ctx.target
            ),
        ));
    }
    let Some(rows) = attempt.report.rows().filter(|_| faults.is_empty()) else {
        return (Listing::Cases(cases), stop);
    };
    let finished: BTreeSet<_> = rows
        .iter()
        .filter(|row| row.reported != Reported::Skipped)
        .map(|row| &row.id)
        .collect();
    let (ran, remaining) = cases.into_iter().partition(|id| finished.contains(id));
    stop.remaining = Some(remaining);
    (Listing::Cases(ran), stop)
}

fn missing_inventory(target: &str, listing: Listing) -> Listing {
    let why = match listing {
        Listing::Unbuilt(d) | Listing::Unknown(d) | Listing::Missed(d) => d.cause,
        Listing::Cases(_) => unreachable!("the inventory was already checked"),
    };
    Listing::Unknown(Diagnostic::error(
        &code::NOT_RUN,
        format!("target `{target}`: could not list cases left after stopping: {why}"),
    ))
}
