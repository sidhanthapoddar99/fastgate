//! The rows a target's cases are judged from, one per selected case, and each case's status.

use super::{CaseStatus, Judged, Why};
use crate::case::{CaseId, CaseResult, Reported, budget_conflict};
use crate::contract::Report;
use crate::judge::evidence::Evidence;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The rows the cases are judged from: the report, or, with a fault, the streamed results when
/// the report is missing or could not be read.
pub(super) fn rows(e: &Evidence) -> &[CaseResult] {
    match e.end.as_ref().map(|end| &end.report) {
        Some(Report::Read(rows)) => rows,
        _ => &e.streamed,
    }
}

/// What streamed must agree with the report it is judged beside: a case the stream ended that was
/// not selected, or that the report gives another outcome, is a contradiction. A case the stream
/// could not name, whose ID begins with `?`, is left to the report, which names it.
pub(super) fn stream_agrees(
    e: &Evidence,
    rows: &[CaseResult],
    selected: &[CaseId],
    by_id: &BTreeMap<&CaseId, &CaseResult>,
    diags: &mut Vec<Diagnostic>,
) {
    if std::ptr::eq(rows, e.streamed.as_slice()) {
        return;
    }
    let chosen: BTreeSet<&CaseId> = selected.iter().collect();
    let mut odd: Vec<&CaseId> = Vec::new();
    for s in e.streamed.iter().filter(|s| !s.id.0.starts_with('?')) {
        let agrees = match by_id.get(&s.id) {
            Some(row) => {
                outcome(row) == outcome(s)
                    && (s.reported != Reported::Passed
                        || !budget_conflict(s.duration, row.duration, e.budget))
            }
            None => s.reported == Reported::Skipped || chosen.contains(&s.id),
        };
        if !agrees && !odd.contains(&&s.id) {
            odd.push(&s.id);
        }
    }
    if !odd.is_empty() {
        diags.push(Diagnostic::error(
            &code::REPORT_DISAGREES,
            format!(
                "target `{}`: the stream and the report disagree on {}",
                e.target,
                named(&odd)
            ),
        ));
    }
}

/// A result's outcome as far as passing goes: passed, not passed, or skipped.
pub(super) fn outcome(r: &CaseResult) -> u8 {
    match r.reported {
        Reported::Passed => 0,
        Reported::Failed | Reported::TimedOut => 1,
        Reported::Skipped => 2,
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
        Reported::Passed if r.flaky() => (CaseStatus::Failed, Some(Why::Flaky)),
        // With no time of its own, a case is held to the bound of its time, by the same rule.
        Reported::Passed => match (r.time_or_bound(), budget) {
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
        case_key: None,
        result,
        status,
        why,
    }
}
