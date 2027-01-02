//! Failure handling for known and uncertain inputs.

use super::{Pending, Run, Snapshot};
use crate::session::{TargetReport, ended_red};
use fastgate_cache::Unkeyable;
use fastgate_cache::ordinary::{Distrust, VerdictKey, Why};
use fastgate_diag::{Diagnostic, codes::run::PASS_NOT_WITHDRAWN};
use std::time::SystemTime;

/// What a run remembers about a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Its first process is about to start.
    Start,
    /// A case of it failed, and it still runs. The first failure is recorded before it is reported, and `since` is when the target began. Whoever is told of the case hears of it after that.
    Failing { since: Option<SystemTime> },
    /// It ended, and the passes say all of it. Only a run whose start ended no pass says so.
    Kept,
    /// It ended, and not green. It began at the time `since`, or with the run when there is none.
    Red { since: Option<SystemTime> },
}

impl Run<'_> {
    /// Remembers `mark` of `target` under the key that this run looked its pass up with, and says
    /// whether it could: a run that did not look `target` up has none, unless the target always
    /// runs, and the start of one that runs some cases alone says nothing. A read audit leaves the
    /// store as it is.
    pub fn mark(&mut self, target: &str, mark: Mark) -> bool {
        let some_cases = self.keeps_to_some(target) && !self.always_runs(target);
        if mark == Mark::Start {
            self.graph_start(target);
        }
        match mark {
            Mark::Start | Mark::Failing { .. } | Mark::Kept if some_cases => false,
            Mark::Start => {
                self.audit || self.pending.contains_key(target) || self.always_runs(target)
            }
            // The start of a target that was looked up says all of it.
            Mark::Failing { .. } | Mark::Kept => self.pending.contains_key(target),
            Mark::Red { .. } => self.mark_red(target),
        }
    }

    pub fn mark_red(&mut self, target: &str) -> bool {
        if self.audit {
            return true;
        }
        if self.always_runs(target) {
            return self.mark_red_unknown(target);
        }
        let Some(failed) = self.failed_key(target) else {
            return false;
        };
        self.invalidate(target, &failed)
    }

    pub(super) fn invalidate(&mut self, target: &str, failed: &VerdictKey) -> bool {
        let ended = self.graph_red(failed);
        self.tell_end(target, ended)
    }

    /// What a failure of `target` is remembered under. `None` when the run did not look it up.
    fn failed_key(&self, target: &str) -> Option<VerdictKey> {
        let pending = self.pending.get(target);
        pending.map(|pending| pending.choice.failed.clone())
    }

    pub(super) fn tell_end(&mut self, target: &str, ended: bool) -> bool {
        if !ended {
            let cause = format!("an older pass of {target} could not be withdrawn");
            self.warn_once(&PASS_NOT_WITHDRAWN, Some(target), &cause);
        }
        ended
    }

    /// What there is to tell a person about the passes, for a run that decides nothing more.
    pub fn said(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.wrong)
    }

    /// Remembers each red end of `ends`, which are those of the targets that were looked up, with the
    /// files as each left them.
    pub(super) fn mark_red_ends<'e>(
        &mut self,
        ends: impl Iterator<Item = (&'e TargetReport, &'e (Pending, Result<Snapshot, Unkeyable>))>,
    ) {
        for (target, (pending, after)) in ends.filter(|(target, _)| ended_red(target)) {
            self.mark_red_after(&target.name, pending, after.as_ref());
        }
    }

    /// Remembers the red end of `target`, looked up as `pending`, for its files as `after` finds them
    /// too, when they are not those of the look. Where nothing keys them any more, nobody knows
    /// which pass the end contradicts, so every pass of the target goes.
    fn mark_red_after(
        &mut self,
        target: &str,
        pending: &Pending,
        after: Result<&Snapshot, &Unkeyable>,
    ) {
        let now = after.ok();
        let now = now.and_then(|after| self.keys(target, &pending.environment, after));
        match now {
            Some(now) if now.failed.selector == pending.choice.failed.selector => (),
            Some(now) => _ = self.invalidate(target, &now.failed),
            None => _ = self.mark_red_unknown(target),
        }
    }

    /// Remembers a red end of `target` over files that nobody knows any more, which ends every pass
    /// of it, and says whether that worked.
    pub(super) fn mark_red_unknown(&mut self, target: &str) -> bool {
        let ended = self.graph_withdraw(target);
        self.tell_end(target, ended)
    }

    pub(super) fn take_back(&self, target: &str, why: Why<'_>) -> Result<Distrust, Unkeyable> {
        let ended = self.graph_withdraw(target);
        let result = self.store.take_back(target, why)?;
        ended
            .then_some(result)
            .ok_or_else(|| Unkeyable::new("the graph could not withdraw the result".into()))
    }
}
