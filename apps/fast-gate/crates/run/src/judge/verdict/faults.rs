//! The faults of a target's verdict: one per kind of case that did not pass, and those of how its
//! runner ended.

use super::{CaseStatus, Inputs, Judged, Why};
use fast_gate_diag::{Code, Diagnostic, codes::run as code};

/// One kind of case that did not pass: its status, the reasons that count (any when empty), and
/// the fault it gives.
struct Kind {
    status: CaseStatus,
    whys: &'static [Why],
    code: &'static Code,
    what: &'static str,
}

const KINDS: &[Kind] = &[
    Kind {
        status: CaseStatus::Failed,
        whys: &[Why::Failed, Why::TimedOut],
        code: &code::CASE_FAILED,
        what: "failed",
    },
    Kind {
        status: CaseStatus::Failed,
        whys: &[Why::OverBudget],
        code: &code::OVER_BUDGET,
        what: "ran over their budget",
    },
    Kind {
        status: CaseStatus::NotRun,
        whys: &[],
        code: &code::NOT_RUN,
        what: "were selected but have no result",
    },
    Kind {
        status: CaseStatus::Unjudged,
        whys: &[Why::OverBudget],
        code: &code::UNJUDGED,
        what: "ran over their budget on an over-full machine",
    },
    Kind {
        status: CaseStatus::Unjudged,
        whys: &[Why::TimedOut],
        code: &code::UNJUDGED,
        what: "were stopped at their cap on an over-full machine",
    },
    Kind {
        status: CaseStatus::Unjudged,
        whys: &[Why::NoTime],
        code: &code::UNJUDGED,
        what: "passed with no time in the report, so their budget could not be judged",
    },
];

/// One fault per kind of case that did not pass, with its count.
pub(super) fn count_faults(t: &str, cases: &[Judged], diags: &mut Vec<Diagnostic>) {
    for k in KINDS {
        let n = cases
            .iter()
            .filter(|c| c.status == k.status)
            .filter(|c| k.whys.is_empty() || c.why.is_some_and(|w| k.whys.contains(&w)))
            .count();
        if n > 0 {
            diags.push(Diagnostic::error(
                k.code,
                format!("target `{t}`: {n} case(s) {}", k.what),
            ));
        }
    }
}

/// The faults in how the runner ended. A kill that stopped a case the report already names as
/// timed out is that case's result. Any other kill cut work short, so nothing the run reported
/// can stand for a whole result. A runner that failed while every case passed disagrees with its
/// own report.
pub(super) fn end_faults(i: &Inputs<'_>, cases: &[Judged], diags: &mut Vec<Diagnostic>) {
    let t = i.target;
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
