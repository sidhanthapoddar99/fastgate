//! Every red end of a test takes the pass away that its program kept, whichever way the run was asked
//! for: also one that reuses nothing, runs some tests alone or checks the target's own pass. Each
//! place that learns how a test ended says so here, before anyone else hears of it, so a run that
//! is killed after it told a failure has ended the pass. A test that was asked for and got no result
//! is no pass either.

use crate::build::Built;
use crate::folder::{PASSES, UNMARKED};
use fastgate_reuse::program::Passes;
use fastgate_run::{CaseId, CaseResult, Reported};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(super) struct Reds<'a> {
    target: &'a str,
    passes: Passes,
    /// Whether a test of the target ended red.
    any: AtomicBool,
    /// The folder of the passes that an older fastgate on this home would take.
    unmarked: PathBuf,
    /// The tests that a call of CTest was asked for and that have no result yet.
    asked: RefCell<BTreeSet<CaseId>>,
}

/// The target ended, and its red end is told after this.
impl Drop for Reds<'_> {
    fn drop(&mut self) {
        if *self.any.get_mut() {
            self.passes.flush_marks();
        }
    }
}

impl<'a> Reds<'a> {
    pub(super) fn new(target: &'a str, built: &Built) -> Self {
        let dir = dir(built);
        Self {
            target,
            passes: Passes::new(&dir),
            unmarked: dir.with_file_name(UNMARKED),
            asked: RefCell::default(),
            any: AtomicBool::new(false),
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
        for id in self.asked.take() {
            self.end(&id);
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
        let passed = rows.iter().filter(|row| row.reported == Reported::Passed);
        for row in passed.filter(|row| !passed_within(row, budget)) {
            self.end(&row.id);
        }
    }

    /// Ends every pass of the test `id`.
    pub(super) fn end(&self, id: &CaseId) {
        self.passes.red(&test(self.target, id));
        self.any.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&self.unmarked);
    }
}

/// The folder of the kept passes, which every checkout of the project shares.
pub(super) fn dir(built: &Built) -> PathBuf {
    // The build folder is `<all>/<id>/build`.
    let all = built.dir.parent().and_then(Path::parent);
    all.map_or_else(|| built.dir.join(PASSES), |all| all.join(PASSES))
}

/// What the passes of the test `id` of `target` are ended by.
pub(super) fn test(target: &str, id: &CaseId) -> String {
    format!("{target} {id}")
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
