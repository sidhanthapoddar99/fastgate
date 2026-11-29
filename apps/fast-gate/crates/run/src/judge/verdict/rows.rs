//! The rows a target's cases are judged from, one per selected case, and each case's status.

use super::{CaseStatus, Inputs, Judged, Why};
use crate::case::{CaseId, CaseResult, Reported};
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The rows the cases are judged from: the report, or the streamed results when the runner keeps
/// no report, or, with a fault, when the report it should have written is missing.
pub(super) fn rows<'a>(i: &Inputs<'a>, diags: &mut Vec<Diagnostic>) -> &'a [CaseResult] {
    match (&i.end.report, i.wants_report) {
        (Some(report), _) => report.as_slice(),
        (None, true) => {
            let why = match &i.end.unreadable {
                Some(why) => format!("its report could not be read: {why}"),
                None => "the runner wrote no report".to_owned(),
            };
            diags.push(Diagnostic::error(
                &code::NO_REPORT,
                format!("target `{}`: {why}", i.target),
            ));
            i.streamed
        }
        (None, false) => i.streamed,
    }
}

/// The row each selected case is judged from. Two rows for one case, or a row that is not a skip
/// for a case that was not selected, contradict the report: each such case gets a fault, exit 3,
/// that names it, and every other case keeps its row. A contested case keeps a failing row,
/// because a failure already reported must not vanish; else it has no result.
pub(super) fn by_case<'r>(
    target: &str,
    results: &'r [CaseResult],
    selected: &[CaseId],
    diags: &mut Vec<Diagnostic>,
) -> BTreeMap<&'r CaseId, &'r CaseResult> {
    let chosen: BTreeSet<&CaseId> = selected.iter().collect();
    let mut seen: BTreeMap<&CaseId, Vec<&CaseResult>> = BTreeMap::new();
    for r in results {
        seen.entry(&r.id).or_default().push(r);
    }
    let (mut twice, mut unselected) = (Vec::new(), Vec::new());
    let mut map = BTreeMap::new();
    for (id, rows) in seen {
        if let [r] = rows[..] {
            if r.reported == Reported::Skipped || chosen.contains(id) {
                map.insert(id, r);
            } else {
                unselected.push(id);
            }
            continue;
        }
        twice.push(id);
        if let Some(f) = rows.iter().find(|r| failing(r)) {
            map.insert(id, *f);
        }
    }
    for (ids, what) in [(twice, "twice"), (unselected, "though not selected")] {
        if !ids.is_empty() {
            diags.push(Diagnostic::error(
                &code::REPORT_DISAGREES,
                format!("target `{target}`: the report holds {} {what}", named(&ids)),
            ));
        }
    }
    map
}

/// Whether the runner reported the case as not passing.
pub(super) fn failing(r: &CaseResult) -> bool {
    matches!(r.reported, Reported::Failed | Reported::TimedOut)
}

/// Up to five case IDs, and how many more.
fn named(ids: &[&CaseId]) -> String {
    let shown: Vec<String> = ids.iter().take(5).map(|id| format!("`{id}`")).collect();
    let more = ids.len().saturating_sub(5);
    let one = if ids.len() == 1 { "case" } else { "cases" };
    match more {
        0 => format!("{one} {}", shown.join(", ")),
        n => format!("{one} {} and {n} more", shown.join(", ")),
    }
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
