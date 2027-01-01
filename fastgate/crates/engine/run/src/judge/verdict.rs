//! Judging a target's run: its results reconciled with the cases it selected, each case judged on
//! its own time against its budget, and one status for the target. Pure, so every rule is tested
//! without a process.
//!
//! A selected case with no result, a missing report, and a runner that failed while every case
//! passed are each "could not run", exit 3, because a green run that covered the wrong cases looks
//! like any other green run. [`decide`] is the only function that gives a target a status.

use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::{Listing, Report, ToolObservation};
use crate::judge::evidence::{Evidence, Pressure};
use fastgate_diag::{Diagnostic, Severity, codes::run as code};
use faults::{count_faults, end_faults};
use rows::{by_case, case, rows, stream_agrees};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// A case's judged status. These four, and no `skipped`, because a case either proved something
/// or it did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseStatus {
    Passed,
    Failed,
    /// Selected, but no result says it ran.
    NotRun,
    /// Stopped under overload, or missing the timing needed to judge it.
    Unjudged,
}

impl CaseStatus {
    /// Every status.
    pub const ALL: [Self; 4] = [Self::Passed, Self::Failed, Self::NotRun, Self::Unjudged];

    /// The word a report and the store give the status, the one serde writes.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::NotRun => "not_run",
            Self::Unjudged => "unjudged",
        }
    }
}

/// Why a case did not pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The test reported a failure.
    Failed,
    /// The runner reported a pass after an earlier failed attempt.
    Flaky,
    /// The runner stopped it at its time cap.
    TimedOut,
    /// An older report failed a pass whose time exceeded its budget.
    OverBudget,
    /// No result for it.
    NoResult,
    /// It passed, but its report gives no time to judge against its budget.
    NoTime,
}

impl Why {
    /// The word a report and the store give the reason, the one serde writes.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Flaky => "flaky",
            Self::TimedOut => "timed_out",
            Self::OverBudget => "over_budget",
            Self::NoResult => "no_result",
            Self::NoTime => "no_time",
        }
    }
}

/// One judged case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Judged {
    #[serde(skip)]
    pub case_key: Option<String>,
    #[serde(flatten)]
    pub result: CaseResult,
    pub status: CaseStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
}

/// A target's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetStatus {
    Passed,
    Failed,
    /// A case or the whole target could not run or could not be judged.
    NotRun,
    /// The runner found no case to run.
    NoTests,
}

impl TargetStatus {
    /// Every status.
    pub const ALL: [Self; 4] = [Self::Passed, Self::Failed, Self::NotRun, Self::NoTests];

    /// The status a report's `word` names, or `None` for a word no target status has.
    pub fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.name() == word)
    }

    /// The word a report and the store give the status, the one serde writes.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::NotRun => "not_run",
            Self::NoTests => "no_tests",
        }
    }
}

/// What judging a target gives: each case, the target's status and the diagnostics that explain it.
/// The exit is always the worst of the diagnostics, and [`decide`] builds the status beside them,
/// so the two never disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub cases: Vec<Judged>,
    /// Cases the runner reported as skipped, which are not selected and prove nothing.
    pub skipped: Vec<CaseId>,
    pub status: TargetStatus,
    pub diagnostics: Vec<Diagnostic>,
    /// The filter matched none of the target's cases and nothing else is wrong: the one miss
    /// another target's match may excuse.
    pub filter_missed: bool,
    /// The texts of a filter of several that took none of the target's cases.
    pub unmatched: Vec<String>,
    /// The packages that the change reaches, when no test does. The target passes on their build.
    pub untested: Vec<String>,
}

/// The one place a target's verdict is decided. A target passes only on positive evidence: its run
/// step ended as expected, every selected case has exactly one final result and it is a pass, the
/// report was read, and no fault was met. A case that failed with clean evidence fails the
/// target, exit 1; a build that failed with clean evidence too. Anything else that is wrong,
/// missing, contradictory or unreadable makes the target not run, exit 3.
pub fn decide(e: &Evidence) -> Verdict {
    let mut diags = e.faults.clone();
    report_fault(e, &mut diags);
    attempt_faults(e, &mut diags);
    if let Pressure::Unread(why) = &e.pressure {
        diags.push((**why).clone());
    }
    let (cases, skipped) = match &e.selection {
        Listing::Cases(selected) => selected_cases(e, selected, &mut diags),
        Listing::Untested(_) => selected_cases(e, &[], &mut diags),
        Listing::Missed(why) | Listing::Unbuilt(why) => {
            diags.push(why.clone());
            no_rows(e, &mut diags);
            (shown_anyway(e, &mut diags), Vec::new())
        }
        Listing::Unknown(why) => {
            diags.push(why.clone());
            (shown_anyway(e, &mut diags), Vec::new())
        }
    };
    count_faults(&e.target, &cases, &mut diags);
    end_faults(e, &cases, &mut diags);
    let status = status(e, &cases, &mut diags);
    let filter_missed = matches!(e.selection, Listing::Missed(_)) && errors(&diags) == 1;
    faults::slow_passes(e, &cases, &mut diags);
    diags.extend(e.warnings.iter().cloned());
    Verdict {
        cases,
        skipped,
        status,
        diagnostics: diags,
        filter_missed,
        unmatched: e.unmatched.clone(),
        untested: match &e.selection {
            Listing::Untested(packages) => packages.clone(),
            _ => Vec::new(),
        },
    }
}

/// Each selected case judged from its one row, and the skipped rows no case was selected for.
fn selected_cases(
    e: &Evidence,
    selected: &[CaseId],
    diags: &mut Vec<Diagnostic>,
) -> (Vec<Judged>, Vec<CaseId>) {
    let rows = rows(e);
    let mut unique = BTreeSet::new();
    if let Some(id) = selected.iter().find(|id| !unique.insert(*id)) {
        diags.push(Diagnostic::error(
            &code::REPORT_DISAGREES,
            format!(
                "target `{}`: case `{id}` was selected more than once",
                e.target
            ),
        ));
    }
    let skipped = rows
        .iter()
        .filter(|r| r.reported == Reported::Skipped && !selected.contains(&r.id))
        .map(|r| r.id.clone())
        .collect();
    // A report that contradicts itself is a fault even when it selects nothing, such as one whose
    // every row is a skip.
    let by_id = by_case(&e.target, rows, selected, diags);
    stream_agrees(e, rows, selected, &by_id, diags);
    let streamed_failures: BTreeMap<_, _> = e
        .streamed
        .iter()
        .filter(|row| rows::failing(row))
        .map(|row| (&row.id, row))
        .collect();
    let cases = selected
        .iter()
        .filter(|id| unique.remove(*id))
        .map(|id| {
            let found = by_id.get(id).copied().map(|row| {
                if rows::failing(row) {
                    row
                } else {
                    streamed_failures.get(id).copied().unwrap_or(row)
                }
            });
            case(id, found, e.budget, e.pressure.might_be_over_full())
        })
        .collect();
    (cases, skipped)
}

/// The cases a runner reported while what it selected is not known: they keep their results,
/// because a failure an agent has already seen must not vanish, but nothing says they were all.
fn shown_anyway(e: &Evidence, diags: &mut Vec<Diagnostic>) -> Vec<Judged> {
    let mut merged: BTreeMap<&CaseId, Vec<&CaseResult>> = BTreeMap::new();
    for row in rows(e).iter().chain(&e.streamed) {
        if row.reported != Reported::Skipped && !row.id.0.starts_with('?') {
            let group = merged.entry(&row.id).or_default();
            if !group.contains(&row) {
                group.push(row);
            }
        }
    }
    merged
        .into_iter()
        .filter_map(|(id, group)| {
            let first = group[0];
            if group
                .iter()
                .any(|row| rows::outcome(row) != rows::outcome(first))
            {
                diags.push(Diagnostic::error(
                    &code::REPORT_DISAGREES,
                    format!("target `{}`: conflicting results for case `{id}`", e.target),
                ));
                return group
                    .into_iter()
                    .find(|row| rows::failing(row))
                    .map(|row| case(id, Some(row), e.budget, e.pressure.might_be_over_full()));
            }
            Some(case(
                id,
                Some(first),
                e.budget,
                e.pressure.might_be_over_full(),
            ))
        })
        .collect()
}

fn attempt_faults(e: &Evidence, diags: &mut Vec<Diagnostic>) {
    match &e.tool {
        ToolObservation::Failed(why) => diags.push(why.clone()),
        ToolObservation::NotApplicable if e.tool_required && e.end.is_some() => {
            diags.push(Diagnostic::error(
                &code::CANNOT_START,
                format!(
                    "target `{}`: the runner's version was not observed",
                    e.target
                ),
            ));
        }
        _ => {}
    }
}

/// Report observation errors apply even when a later producer did not select any case.
fn report_fault(e: &Evidence, diags: &mut Vec<Diagnostic>) {
    let Some(end) = &e.end else { return };
    let why = match &end.report {
        Report::Read(_) => return,
        Report::Missing
            if end.no_cases
                || (end.exit == Some(101) && matches!(e.selection, Listing::Unbuilt(_))) =>
        {
            return;
        }
        Report::Missing => "the runner wrote no report".to_owned(),
        Report::Unreadable(why) => format!("its report could not be read: {why}"),
    };
    diags.push(Diagnostic::error(
        &code::NO_REPORT,
        format!("target `{}`: {why}", e.target),
    ));
}

/// A miss or a failed build ran no case, so any case the runner reported contradicts it.
fn no_rows(e: &Evidence, diags: &mut Vec<Diagnostic>) {
    let reported = e.end.as_ref().and_then(|end| end.report.rows());
    let ran = |row: &crate::CaseResult| {
        row.reported != Reported::Skipped || !matches!(e.selection, Listing::Missed(_))
    };
    if e.streamed
        .iter()
        .chain(reported.into_iter().flatten())
        .any(ran)
    {
        diags.push(Diagnostic::error(
            &code::REPORT_DISAGREES,
            format!(
                "target `{}`: no case could have run, but the runner reported cases",
                e.target
            ),
        ));
    }
}

/// The target's status from its cases and diagnostics. Only a run with no error, an end, and every
/// one of its selected cases passed is a pass, and so is a build of all that a change reaches when no
/// test does; a run that has no error but lacks that is given a fault, because a pass is never the
/// default.
fn status(e: &Evidence, cases: &[Judged], diags: &mut Vec<Diagnostic>) -> TargetStatus {
    if matches!(&e.selection, Listing::Cases(s) if s.is_empty()) && errors(diags) == 0 {
        diags.push(Diagnostic::error(
            &code::NO_TESTS,
            format!("target `{}`: it selected no test case", e.target),
        ));
        return TargetStatus::NoTests;
    }
    match fastgate_diag::exit_code(diags) {
        0 => {
            let shown = e.end.is_some()
                && (!cases.is_empty() || matches!(e.selection, Listing::Untested(_)))
                && cases.iter().all(|c| c.status == CaseStatus::Passed);
            if shown {
                return TargetStatus::Passed;
            }
            diags.push(Diagnostic::error(
                &code::NOT_RUN,
                format!("target `{}`: nothing shows that its cases passed", e.target),
            ));
            TargetStatus::NotRun
        }
        // The runner itself said why there is no case.
        1 if cases.is_empty() && only(diags, &code::NO_TESTS) => TargetStatus::NoTests,
        1 => TargetStatus::Failed,
        2 if matches!(e.selection, Listing::Missed(_)) && errors(diags) == 1 => {
            TargetStatus::NoTests
        }
        _ => TargetStatus::NotRun,
    }
}

fn only(diags: &[Diagnostic], wanted: &fastgate_diag::Code) -> bool {
    let mut errors = diags.iter().filter(|d| d.severity == Severity::Error);
    errors.all(|d| d.code.id == wanted.id)
}

fn errors(diags: &[Diagnostic]) -> usize {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count()
}

mod faults;
mod rows;

#[cfg(test)]
mod tests;
