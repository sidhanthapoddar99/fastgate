//! Every red end of a test takes the pass away that its program kept, whichever way the run was
//! asked for: also one that reuses nothing, runs some tests alone or checks the target's own pass.
//! Each place that learns how a test ended says so here, before anyone else hears of it, so a run
//! that is killed after it told a failure has ended the pass on the run graph. A test that was
//! asked for and got no result is no pass either.

use fastgate_run::contract::Programs;
use fastgate_run::{CaseId, CaseResult, Reported};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::time::Duration;

pub(super) struct Reds<'a> {
    programs: Option<&'a Programs>,
    /// The tests that a call of CTest was asked for and that have no result yet.
    asked: RefCell<BTreeSet<CaseId>>,
}

impl<'a> Reds<'a> {
    pub(super) fn new(programs: Option<&'a Programs>) -> Self {
        Self {
            programs,
            asked: RefCell::default(),
        }
    }

    /// Hears that a call of CTest starts for the tests `ids`.
    pub(super) fn ask(&self, ids: &BTreeSet<&CaseId>) {
        let ids = ids.iter().map(|id| (*id).clone());
        self.asked.borrow_mut().extend(ids);
    }

    /// Hears that no call of CTest runs any more. A test that still has no result ended with a call
    /// that was cut off, by the target's time limit or by a crash of CTest, and the test itself can
    /// be the cause.
    pub(super) fn all_ended(&self) {
        let unfinished: Vec<String> = self.asked.take().into_iter().map(|id| id.0).collect();
        if let Some(programs) = self.programs {
            programs.reds(&unfinished);
        }
    }

    /// Hears how the test of `row` ended.
    pub(super) fn hear(&self, row: &CaseResult) {
        self.asked.borrow_mut().remove(&row.id);
        if super::failed(row) {
            self.end(&row.id);
        }
    }

    /// Hears the last word on the tests of `rows`: one that passed and that the judge will not call
    /// a pass of its first attempt within `budget` is no pass to keep either.
    pub(super) fn hear_last(&self, rows: &[CaseResult], budget: Option<Duration>) {
        let overdue = overdue_or_retried(rows, budget);
        if let Some(programs) = self.programs {
            programs.reds(&overdue);
        }
    }

    /// Ends every pass of the test `id` on the run graph.
    pub(super) fn end(&self, id: &CaseId) {
        if let Some(programs) = self.programs {
            programs.red(&id.0);
        }
    }
}

/// The passed rows whose pass cannot stay because they were retried or exceeded `budget`.
pub(super) fn overdue_or_retried(rows: &[CaseResult], budget: Option<Duration>) -> Vec<String> {
    rows.iter()
        .filter(|row| row.reported == Reported::Passed && !passed_within(row, budget))
        .map(|row| row.id.0.clone())
        .collect()
}

/// Whether the test passed on its first attempt within its budget, as the judge will find it, so
/// its pass may be kept. The budget is one of the target's settings, which the key holds.
pub(super) fn passed_within(row: &CaseResult, budget: Option<Duration>) -> bool {
    let timed = budget.is_none_or(|budget| row.time_or_bound().is_some_and(|took| took <= budget));
    row.reported == Reported::Passed && first_attempt(row) && timed
}

/// Whether the runner says the test ran once: a retry count of none and no earlier attempt.
fn first_attempt(row: &CaseResult) -> bool {
    row.retries == Some(0) && !row.retried()
}

#[cfg(test)]
mod tests;
