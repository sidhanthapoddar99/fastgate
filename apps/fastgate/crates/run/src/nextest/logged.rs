//! The target log's copy of each failed case, written as the case ends, so a run stopped before
//! its report keeps every failure that already ended.

use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::{Report, RunCtx};
use std::collections::BTreeMap;

/// What the target log holds for each case that did not pass, as the runner streamed it.
#[derive(Debug, Default)]
pub(super) struct Logged {
    cases: BTreeMap<CaseId, CaseResult>,
    /// Each streamed copy holds everything its report row will, because both come from one
    /// runner event, so the report adds to a copy only when the copy was cut.
    whole: bool,
}

impl Logged {
    /// For a runner whose streamed failure holds all that its report row will.
    pub fn whole() -> Self {
        Self {
            cases: BTreeMap::new(),
            whole: true,
        }
    }

    /// Writes a case that did not pass to the target log as it ends: its ID, outcome, message and
    /// captured output, because the failure view shows only its first lines and points there.
    pub fn case(&mut self, ctx: &RunCtx<'_>, case: &CaseResult) {
        if matches!(case.reported, Reported::Passed | Reported::Skipped) {
            return;
        }
        ctx.launcher.note(&case.log_block());
        self.cases.insert(case.id.clone(), case.clone());
    }

    /// Writes each failure of the final report: whole when nothing streamed it, nothing more for
    /// a whole streamed copy, and otherwise each field whose text the streamed copy lacked.
    pub fn report(&self, ctx: &RunCtx<'_>, report: &Report) {
        let Report::Read(rows) = report else { return };
        for row in rows
            .iter()
            .filter(|r| matches!(r.reported, Reported::Failed | Reported::TimedOut))
        {
            match self.cases.get(&row.id) {
                None => ctx.launcher.note(&row.log_block()),
                Some(logged) if self.whole && logged.output_bytes_dropped == 0 => {}
                Some(logged) => {
                    if let Some(more) = row.details_beyond(logged) {
                        ctx.launcher.note(&more);
                    }
                }
            }
        }
    }
}
