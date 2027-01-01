//! The faults of a target's verdict: one per kind of case that did not pass, and those of how its
//! runner ended.

use super::rows::failing;
use super::{CaseStatus, Judged, Why};
use crate::contract::Listing;
use crate::judge::evidence::Evidence;
use crate::running::Long;
use fastgate_diag::{Code, Cost, Diagnostic, codes::run as code};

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
        whys: &[Why::Flaky],
        code: &code::FLAKY_CASE,
        what: "were flaky: passed only after a retry",
    },
    Kind {
        status: CaseStatus::Failed,
        whys: &[Why::Failed, Why::TimedOut],
        code: &code::CASE_FAILED,
        what: "failed",
    },
    Kind {
        status: CaseStatus::NotRun,
        whys: &[],
        code: &code::NOT_RUN,
        what: "were selected but have no result",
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
        what: "passed with no time in the report, so their `case-limit` could not be judged",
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

/// A completed pass is still a pass even when other work delayed it. A runner
/// that only timed the whole suite can state a bound, never an exact case time.
pub(super) fn slow_passes(e: &Evidence, cases: &[Judged], diags: &mut Vec<Diagnostic>) {
    let Some(limit) = e.budget else {
        return;
    };
    for case in cases
        .iter()
        .filter(|case| case.status == CaseStatus::Passed)
    {
        let row = &case.result;
        let Some(took) = row.time_or_bound().filter(|time| *time > limit) else {
            continue;
        };
        let measure = match (row.duration, row.replayed) {
            (None, _) => "upper bound",
            (_, crate::Replay::Tool) => "saved time",
            _ => "time",
        };
        let why = format!(
            "target `{}`: `{}` passed, {measure} {took:?} over `case-limit` {limit:?}",
            e.target, row.id
        );
        let ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
        let warning = Diagnostic::warning(&code::OVER_BUDGET, why).of_check(&e.target);
        diags.push(warning.about(&row.id.0).costs(Cost::Ms(ms)));
    }
}

/// The faults in how the run step ended, read against what the selection claims. Only a whole
/// command stopped at its own cap has the kill as its result; any other kill cut work short that
/// its report may not hold, even when a case had timed out before it. With cases, the exit is read
/// against what they reported, not how they were judged, because a case over its budget still
/// passed as far as the runner knows: a runner that failed while no case failed, or exited 0
/// while one did, did not end the way its report says. A miss or a failed build ran no case, so
/// only a clean end, or the runner's own exit for no case, agrees with it.
pub(super) fn end_faults(e: &Evidence, cases: &[Judged], diags: &mut Vec<Diagnostic>) {
    let t = &e.target;
    let Some(end) = &e.end else {
        if matches!(e.selection, Listing::Cases(_)) {
            diags.push(Diagnostic::error(
                &code::CANNOT_START,
                format!("target `{t}`: its run step never started"),
            ));
        }
        return;
    };
    let own_cap = matches!(cases, [c] if c.result.whole && c.why == Some(Why::TimedOut));
    if end.killed && !own_cap {
        let killed = Diagnostic::error(
            &code::INTERRUPTED,
            format!("target `{t}`: its process tree was killed at its time cap"),
        );
        let named = Long::ran_until_stop(&e.cut).into_iter();
        diags.push(named.fold(killed, |killed, line| killed.note(line)));
    }
    let how = end.exit.map_or("was killed by a signal".to_owned(), |c| {
        format!("exited {c}")
    });
    let disagrees = |why: &str| {
        Diagnostic::error(
            &code::EXIT_DISAGREES,
            format!("target `{t}`: the runner {how}, {why}"),
        )
    };
    if end.crashed {
        diags.push(disagrees("which is no test result"));
        return;
    }
    if end.killed {
        return;
    }
    let rows = super::rows::rows(e);
    let any_failed = rows.iter().any(failing);
    if end.exit == Some(0) && any_failed {
        diags.push(disagrees("but it reported a failed case"));
        return;
    }
    // Some runners can reject a flaky pass themselves. An exit of zero still agrees
    // with the last attempt, but a nonzero exit can be explained by the retry.
    let any_failed = any_failed || rows.iter().any(crate::CaseResult::flaky);
    if end.exit.is_some_and(|exit| exit != 0 && exit != 101) && !end.no_cases && !any_failed {
        diags.push(disagrees("but it reported no failed case"));
        return;
    }
    match &e.selection {
        Listing::Cases(selected) => {
            if end.no_cases && !selected.is_empty() {
                diags.push(disagrees(
                    "its exit for a run of no case, though cases were selected",
                ));
            } else if !any_failed && end.exit != Some(0) && !end.no_cases {
                diags.push(disagrees("but it reported no failed case"));
            }
        }
        Listing::Missed(_) if end.exit != Some(0) && !end.no_cases => {
            diags.push(disagrees("though the filter took no case"));
        }
        _ => {}
    }
}
