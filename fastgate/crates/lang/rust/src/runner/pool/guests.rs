//! The cases that run on a core which a suite holds and leaves idle, at a low priority. A case that does
//! not pass there may only have lacked the core, so it runs again on a slot of its own, and only that
//! run counts.

use super::slots::Launch;
use super::workers::Desk;
use crate::jobs::CASE_BYTES;
use crate::runner::harness::{Case, Completed};
use crate::runner::{incomplete, remaining};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::case::CaseId;
use fastgate_schedule::run_table::{Next, Takes};
use std::collections::BTreeSet;

/// The turn of a case that runs again: it needs a slot of its own, as one that failed the last time.
const AGAIN: Next = Next::Case {
    failed: true,
    takes: Takes::Unknown,
};

impl Desk<'_> {
    /// Runs `case` to the end that counts. `None` when the queue stopped before that.
    pub(super) fn counting(
        &self,
        case: &Case,
        launch: Launch,
    ) -> fastgate_diag::Result<Option<Completed>> {
        let (ctx, guest) = (self.pool.ctx, launch.is_guest());
        let done = self.ran(case, launch)?;
        if !guest || !done.missed(ctx.run.budget) {
            return Ok(Some(done));
        }
        ctx.launcher.note(&format!(
            "{} did not pass on a core that another suite left idle, so it runs again on a thread of \
             its own",
            case.id
        ));
        let stop = || self.queue.stopped();
        let own = self.asker.wait(AGAIN, CASE_BYTES, &stop);
        let Some(own) = own.map_err(|why| incomplete(ctx, why))? else {
            return remaining(ctx, self.pool.deadline).map(|_| None);
        };
        let done = self.ran(case, own)?;
        if done.row.is_some() && !done.missed(ctx.run.budget) {
            lock(&self.counts.passed_alone).insert(case.id.clone());
        }
        Ok(Some(done))
    }
}

/// Names the cases of `target` that passed only on a slot of their own.
pub(super) fn warning(target: &str, cases: &BTreeSet<CaseId>) -> Option<Diagnostic> {
    let names: Vec<_> = cases.iter().map(|id| format!("`{id}`")).collect();
    let text = format!(
        "target `{target}`: {} did not pass on a core that another suite left idle, and passed on a \
         thread of its own. Only that pass counts",
        names.join(", ")
    );
    (!names.is_empty()).then(|| Diagnostic::warning(&code::FLAKY_CASE, text))
}
