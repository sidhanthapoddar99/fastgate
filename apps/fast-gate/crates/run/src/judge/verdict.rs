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
use faults::{count_faults, end_faults};
use rows::{case, one_row_each, rows};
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
    let skipped = i
        .end
        .report
        .iter()
        .flatten()
        .filter(|r| r.reported == Reported::Skipped && !i.selected.contains(&r.id))
        .count();
    if i.selected.is_empty() {
        return nothing_selected(i, skipped);
    }
    let mut diags = Vec::new();
    let results = rows(i, &mut diags);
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
    count_faults(i.target, &cases, &mut diags);
    end_faults(i, &cases, &mut diags);
    let status = status(&cases, &diags);
    Verdict {
        cases,
        skipped,
        status,
        diagnostics: diags,
    }
}

/// The verdict of a target that selected no case. With no report there is nothing to say there
/// were no cases, so a missing report is could-not-run.
fn nothing_selected(i: &Inputs<'_>, skipped: usize) -> Verdict {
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
    Verdict {
        cases: Vec::new(),
        skipped,
        status,
        diagnostics: vec![Diagnostic::error(
            c,
            format!("target `{}`: {what}", i.target),
        )],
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

fn status(cases: &[Judged], diags: &[Diagnostic]) -> TargetStatus {
    if cases.iter().any(|c| c.status == CaseStatus::Failed) {
        TargetStatus::Failed
    } else if fast_gate_diag::exit_code(diags) > 0 {
        TargetStatus::NotRun
    } else {
        TargetStatus::Passed
    }
}

mod faults;
mod rows;

#[cfg(test)]
mod tests;
