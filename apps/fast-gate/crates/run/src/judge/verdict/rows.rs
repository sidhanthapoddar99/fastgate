//! The rows a target's cases are judged from, one per selected case, and each case's status.

use super::{CaseStatus, Inputs, Judged, Why};
use crate::case::{CaseId, CaseResult, Reported};
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeMap;
use std::time::Duration;

/// The rows the cases are judged from: the report, or the streamed results when the runner keeps
/// no report, or, with a fault, when the report it should have written is missing.
pub(super) fn rows<'a>(i: &Inputs<'a>, diags: &mut Vec<Diagnostic>) -> &'a [CaseResult] {
    match (&i.end.report, i.wants_report) {
        (Some(report), _) => report.as_slice(),
        (None, true) => {
            diags.push(Diagnostic::error(
                &code::NO_REPORT,
                format!("target `{}`: the runner wrote no report", i.target),
            ));
            i.streamed
        }
        (None, false) => i.streamed,
    }
}

/// The results by case, when each selected case has at most one row and every row that is not a
/// skip belongs to a selected case; else the error that says which does not.
pub(super) fn one_row_each<'r>(
    target: &str,
    results: &'r [CaseResult],
    selected: &[CaseId],
) -> Result<BTreeMap<&'r CaseId, &'r CaseResult>, Box<Diagnostic>> {
    let chosen: std::collections::BTreeSet<&CaseId> = selected.iter().collect();
    let mut map = BTreeMap::new();
    for r in results {
        if map.insert(&r.id, r).is_some() {
            return Err(Box::new(Diagnostic::error(
                &code::REPORT_DISAGREES,
                format!("target `{target}`: the report holds case `{}` twice", r.id),
            )));
        }
        if r.reported != Reported::Skipped && !chosen.contains(&r.id) {
            return Err(Box::new(Diagnostic::error(
                &code::REPORT_DISAGREES,
                format!(
                    "target `{target}`: the report holds case `{}`, which was not selected",
                    r.id
                ),
            )));
        }
    }
    Ok(map)
}

pub(super) fn case(
    id: &CaseId,
    found: Option<&CaseResult>,
    budget: Option<Duration>,
    over_full: bool,
) -> Judged {
    let Some(r) = found else {
        return judged(
            CaseResult::new(id.clone(), Reported::Skipped, None),
            CaseStatus::NotRun,
            Some(Why::NoResult),
        );
    };
    let (status, why) = match r.reported {
        Reported::Failed => (CaseStatus::Failed, Some(Why::Failed)),
        // A case stopped at its cap on an over-full machine may only have waited for a CPU.
        Reported::TimedOut if over_full => (CaseStatus::Unjudged, Some(Why::TimedOut)),
        Reported::TimedOut => (CaseStatus::Failed, Some(Why::TimedOut)),
        Reported::Skipped => (CaseStatus::NotRun, Some(Why::NoResult)),
        Reported::Passed => match (r.duration, budget) {
            (Some(d), Some(b)) if d > b && over_full => {
                (CaseStatus::Unjudged, Some(Why::OverBudget))
            }
            (Some(d), Some(b)) if d > b => (CaseStatus::Failed, Some(Why::OverBudget)),
            (None, Some(_)) => (CaseStatus::Unjudged, Some(Why::NoTime)),
            _ => (CaseStatus::Passed, None),
        },
    };
    judged(r.clone(), status, why)
}

fn judged(result: CaseResult, status: CaseStatus, why: Option<Why>) -> Judged {
    Judged {
        result,
        status,
        why,
    }
}
