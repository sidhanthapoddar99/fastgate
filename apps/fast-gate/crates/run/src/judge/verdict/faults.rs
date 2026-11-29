//! The faults of a target's verdict: one per kind of case that did not pass, and those of how its
//! runner ended.

use super::rows::failing;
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

/// The faults in how the runner ended. Only a whole command stopped at its own cap has the kill
/// as its result; any other kill cut work short that its report may not hold, even when a case
/// had timed out before it. The runner's exit is read against what the cases reported, not how
/// they were judged, because a case over its budget still passed as far as the runner knows: a
/// runner that failed while no case it reported failed did not end the way its report says.
pub(super) fn end_faults(i: &Inputs<'_>, cases: &[Judged], diags: &mut Vec<Diagnostic>) {
    let t = i.target;
    let own_cap = matches!(cases, [c] if c.result.whole && c.why == Some(Why::TimedOut));
    if i.end.killed && !own_cap {
        diags.push(Diagnostic::error(
            &code::INTERRUPTED,
            format!("target `{t}`: its process tree was killed at its time cap"),
        ));
    }
    let how = i.end.exit.map_or("was killed by a signal".to_owned(), |c| {
        format!("exited {c}")
    });
    let none_failed = !cases.iter().any(|c| failing(&c.result));
    if i.end.crashed {
        diags.push(Diagnostic::error(
            &code::EXIT_DISAGREES,
            format!("target `{t}`: the runner {how}, which is no test result"),
        ));
    } else if none_failed && i.end.exit != Some(0) && !i.end.killed {
        diags.push(Diagnostic::error(
            &code::EXIT_DISAGREES,
            format!("target `{t}`: the runner {how}, but it reported no failed case"),
        ));
    }
}
