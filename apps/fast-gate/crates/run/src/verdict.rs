//! Judging a target's run: its results reconciled with the cases it selected, each case judged on
//! its own time against its budget, and one status for the target. Pure, so every rule is tested
//! without a process.
//!
//! A selected case with no result, a missing report, and a runner that failed while every case
//! passed are each "could not run", exit 3, because a green run that covered the wrong cases looks
//! like any other green run.

use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::RunEnd;
use fast_gate_diag::{Diagnostic, codes::run as code};
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;

/// A case's judged status. These four, and no `skipped`, because a case either proved something
/// or it did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseStatus {
    Passed,
    Failed,
    /// Selected, but no result says it ran.
    NotRun,
    /// Over budget while the machine was over-full, so neither passed nor failed.
    Unjudged,
}

/// Why a case did not pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The test reported a failure.
    Failed,
    /// The runner stopped it at its time cap.
    TimedOut,
    /// It passed, but its own time was over its budget.
    OverBudget,
    /// No result for it.
    NoResult,
    /// It passed, but its report gives no time to judge against its budget.
    NoTime,
}

/// One judged case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Judged {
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub cases: Vec<Judged>,
    /// Cases the runner reported as skipped, which are not selected and prove nothing.
    pub skipped: usize,
    pub status: TargetStatus,
    pub diagnostics: Vec<Diagnostic>,
}

/// What a verdict reads.
pub struct Inputs<'a> {
    pub target: &'a str,
    /// The cases the run selected, in order.
    pub selected: &'a [CaseId],
    /// What the runner streamed as cases ended.
    pub streamed: &'a [CaseResult],
    pub end: &'a RunEnd,
    /// The runner promised a final report, so a missing one is a fault.
    pub wants_report: bool,
    pub budget: Option<Duration>,
    /// The machine was over-full while the target ran.
    pub over_full: bool,
}

/// Judges one target's run.
pub fn judge(i: &Inputs<'_>) -> Verdict {
    let mut diags = Vec::new();
    let skipped = i
        .end
        .report
        .iter()
        .flatten()
        .filter(|r| r.reported == Reported::Skipped && !i.selected.contains(&r.id))
        .count();
    if i.selected.is_empty() {
        // With no report there is nothing to say there were no cases.
        let (c, status, what) = match (&i.end.report, i.wants_report) {
            (None, true) => (
                &code::NO_REPORT,
                TargetStatus::NotRun,
                "the runner wrote no report",
            ),
            _ => (
                &code::NO_TESTS,
                TargetStatus::NoTests,
                "it selected no test case",
            ),
        };
        diags.push(Diagnostic::error(
            c,
            format!("target `{}`: {what}", i.target),
        ));
        return Verdict {
            cases: Vec::new(),
            skipped,
            status,
            diagnostics: diags,
        };
    }
    let results = match (&i.end.report, i.wants_report) {
        (Some(report), _) => report.as_slice(),
        (None, true) => {
            diags.push(Diagnostic::error(
                &code::NO_REPORT,
                format!("target `{}`: the runner wrote no report", i.target),
            ));
            i.streamed
        }
        (None, false) => i.streamed,
    };
    let by_id = match one_row_each(i.target, results, i.selected) {
        Ok(map) => map,
        Err(d) => {
            diags.push(*d);
            BTreeMap::new()
        }
    };
    let cases: Vec<Judged> = i
        .selected
        .iter()
        .map(|id| case(id, by_id.get(id).copied(), i.budget, i.over_full))
        .collect();
    tail_faults(i, &cases, &mut diags);
    let status = status(&cases, &diags);
    Verdict {
        cases,
        skipped,
        status,
        diagnostics: diags,
    }
}

/// The verdict of a target whose runner stopped with `fault` after some cases had ended: those
/// cases keep their results, because a failure an agent has already seen must not vanish, but
/// nothing says they were all, so the target cannot pass.
pub fn cut_short(
    fault: Diagnostic,
    streamed: &[CaseResult],
    budget: Option<Duration>,
    over_full: bool,
) -> Verdict {
    let cases: Vec<Judged> = streamed
        .iter()
        .filter(|r| r.reported != Reported::Skipped)
        .map(|r| case(&r.id, Some(r), budget, over_full))
        .collect();
    let failed = cases
        .iter()
        .filter(|c| c.status == CaseStatus::Failed)
        .count();
    let status = if failed > 0 || fault.code.exit == fast_gate_diag::ExitClass::Failed {
        TargetStatus::Failed
    } else {
        TargetStatus::NotRun
    };
    let mut diagnostics = vec![fault];
    if failed > 0 {
        diagnostics.push(Diagnostic::error(
            &code::CASE_FAILED,
            format!("{failed} case(s) failed before the runner stopped"),
        ));
    }
    Verdict {
        cases,
        skipped: 0,
        status,
        diagnostics,
    }
}

/// The results by case, when each selected case has at most one row and every row that is not a
/// skip belongs to a selected case; else the error that says which does not.
fn one_row_each<'r>(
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

fn case(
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

/// The faults that belong to the target as a whole, and one diagnostic per kind of bad case.
fn tail_faults(i: &Inputs<'_>, cases: &[Judged], diags: &mut Vec<Diagnostic>) {
    let count = |s: CaseStatus, w: Option<Why>| {
        cases
            .iter()
            .filter(|c| c.status == s && (w.is_none() || c.why == w))
            .count()
    };
    let t = i.target;
    let failed = count(CaseStatus::Failed, Some(Why::Failed))
        + count(CaseStatus::Failed, Some(Why::TimedOut));
    let over = count(CaseStatus::Failed, Some(Why::OverBudget));
    let not_run = count(CaseStatus::NotRun, None);
    let unjudged = count(CaseStatus::Unjudged, Some(Why::OverBudget));
    let no_time = count(CaseStatus::Unjudged, Some(Why::NoTime));
    let mut add = |n: usize, c: &'static fast_gate_diag::Code, what: &str| {
        if n > 0 {
            diags.push(Diagnostic::error(
                c,
                format!("target `{t}`: {n} case(s) {what}"),
            ));
        }
    };
    add(failed, &code::CASE_FAILED, "failed");
    add(over, &code::OVER_BUDGET, "ran over their budget");
    add(not_run, &code::NOT_RUN, "were selected but have no result");
    add(
        unjudged,
        &code::UNJUDGED,
        "ran over their budget on an over-full machine",
    );
    add(
        count(CaseStatus::Unjudged, Some(Why::TimedOut)),
        &code::UNJUDGED,
        "were stopped at their cap on an over-full machine",
    );
    add(
        no_time,
        &code::UNJUDGED,
        "passed with no time in the report, so their budget could not be judged",
    );
    // A kill that stopped a case the report already names as timed out is that case's result. Any
    // other kill cut work short, so nothing the run reported can stand for a whole result.
    let timed_out = cases.iter().any(|c| c.why == Some(Why::TimedOut));
    if i.end.killed && !timed_out {
        diags.push(Diagnostic::error(
            &code::INTERRUPTED,
            format!("target `{t}`: its process tree was killed at its time cap"),
        ));
    }
    let all_passed = cases.iter().all(|c| c.status == CaseStatus::Passed);
    if all_passed && i.end.exit != Some(0) && !i.end.killed {
        let how = i.end.exit.map_or("was killed by a signal".to_owned(), |c| {
            format!("exited {c}")
        });
        diags.push(Diagnostic::error(
            &code::EXIT_DISAGREES,
            format!("target `{t}`: the runner {how}, but every selected case passed"),
        ));
    }
}

fn status(cases: &[Judged], diags: &[Diagnostic]) -> TargetStatus {
    if cases.iter().any(|c| c.status == CaseStatus::Failed) {
        TargetStatus::Failed
    } else if fast_gate_diag::exit_code(diags) > 0 {
        TargetStatus::NotRun
    } else {
        TargetStatus::Passed
    }
}

#[cfg(test)]
mod tests;
