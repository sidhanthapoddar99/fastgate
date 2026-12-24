//! What a run remembers of a target so that no older pass outlives it.
//!
//! One question decides for each target: did this run look its pass up? If it did, and starts the
//! target although a pass matches, the run has the last word on those files. The start ends the
//! pass, whatever becomes of the run then, any end but a green one ends it once more, and a green
//! end stores a new one, unless another run was red or started it meanwhile. A step, a build or
//! another program can write an input after the look and before the test reads it, so an end that
//! is not green ends the passes over the files as they are then too. A pass can also rest on a file
//! beside the key, such as an ignored file that a test opens. It goes whatever that file is at both
//! looks, because the file can have been the pass's own while the test read it.
//!
//! A unit that several targets of a run have as a part ends once for each of them, also in workers
//! of their own. Red once in a run is red: the mark of a red end names the run, and no green end of
//! that run stores a pass over the same files.
//!
//! If it did not look, the start says nothing: such a run keeps no pass, so a green end would cost
//! the next run the whole target. Any end but a green one then ends the passes over the files as
//! they are at that moment, and every pass of the target when one of its files was written since
//! the target began. The start of a run that a filter keeps to some cases says nothing either,
//! because a green end of them brings no new pass of the whole target. Its red end is like that of
//! any run that looked. Both can be gone before their target ended. So they note that the target
//! runs and whether a case of it failed, and the process that outlives them ends the pass unless
//! only a stop ended the target.
//!
//! Six limits are accepted. Four are of a run that did not look, the first one also of a run of some
//! cases:
//! - One that is stopped before its target ended, and before a case of it failed, leaves the older
//!   pass, which stands on a green run of its own. The stop can come from the user, from another
//!   target's failure or from a shared service of another one that died. The same goes for one
//!   whose every process is killed at once, the one that the user started included. One that is
//!   killed under the lease of another command leaves it until that command ends.
//! - A target that deletes a file Git does not track, which no index of the checkout had seen,
//!   leaves the pass that knew the file. Only the times of folders would tell, and many tools move
//!   those in every run.
//! - A target that puts a folder in the place of another leaves the pass that knew the first one,
//!   when the files in the new folder are older than the run and the folder itself is not. An
//!   ordinary write in a folder looks the same, and it would end every pass.
//! - On Windows, which tells no change time, a target that writes a file in place and leaves it an
//!   old write time leaves the pass that knew the earlier text. A test that resets a file with a
//!   copy that keeps times, such as Python's `shutil.copy2`, does that. A folder that is put in
//!   the place of another one does it too.
//!
//! The fifth is of a run that looked. A file of the key that is another one at the look and at the
//! end, and was put back only while the test read it, leaves the pass over that text. Every edit
//! during a red run would cost the target all its passes otherwise.
//!
//! The sixth is of any run. The store deletes its oldest entries when it is over its size limit,
//! the marks among them. A mark that is written and deleted while another run of the target is
//! under way does not reach that run. It takes a full store of newer passes, or a checkout whose
//! limit keeps none.

use super::{Pending, Run, Snapshot};
use crate::session::{TargetReport, ended_red};
use fastgate_cache::Unkeyable;
use fastgate_cache::ordinary::{Distrust, VerdictKey, Why, Within};
use std::collections::BTreeSet;
use std::time::SystemTime;

/// What a run remembers about a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Its first process is about to start.
    Start,
    /// A case of it failed, and it still runs. Only a run whose start ended no pass says so.
    Failing,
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
        let some_cases = self.filters.on(target).is_some() && !self.always_runs(target);
        if mark == Mark::Start {
            self.graph_start(target);
        }
        match mark {
            Mark::Start | Mark::Failing | Mark::Kept if some_cases => false,
            Mark::Start => self.mark_start(target),
            // The start of a target that was looked up says all of it.
            Mark::Failing | Mark::Kept => self.pending.contains_key(target),
            Mark::Red { .. } => self.mark_red(target),
        }
    }

    pub fn mark_red(&self, target: &str) -> bool {
        if self.audit {
            return true;
        }
        if self.always_runs(target) {
            self.passes().fail(&self.always_failed(target));
            self.graph_withdraw(target);
            return true;
        }
        let Some(pending) = self.pending.get(target) else {
            return false;
        };
        self.fail(target, &pending.choice.failed);
        true
    }

    /// Remembers each red end of `ends`, which are those of the targets that were looked up, with the
    /// files as each left them.
    pub(super) fn mark_red_ends<'e>(
        &self,
        ends: impl Iterator<Item = (&'e TargetReport, &'e (Pending, Result<Snapshot, Unkeyable>))>,
    ) -> BTreeSet<String> {
        let red = ends.filter(|(target, _)| ended_red(target));
        let red = red.filter(|(target, (pending, after))| {
            self.mark_red_after(&target.name, pending, after.as_ref())
        });
        red.map(|(target, _)| target.name.clone()).collect()
    }

    /// Remembers the red end of `target`, looked up as `pending`, for its files as `after` finds them
    /// too, when they are not those of the look. Where nothing keys them any more, nobody knows
    /// which pass the end contradicts, so every pass of the target goes.
    fn mark_red_after(
        &self,
        target: &str,
        pending: &Pending,
        after: Result<&Snapshot, &Unkeyable>,
    ) -> bool {
        let now = after.ok();
        let now = now.and_then(|after| self.keys(target, &pending.environment, after));
        match now {
            Some(now) if now.failed.selector == pending.choice.failed.selector => return true,
            Some(now) => self.fail(target, &now.failed),
            None => self.mark_red_unknown(target),
        }
        false
    }

    /// Remembers a failure of `target` under the key `failed`.
    pub(super) fn fail(&self, target: &str, failed: &VerdictKey) {
        self.passes().fail(failed);
        self.graph_red(target, failed);
    }

    /// Remembers a red end of `target` over files that nobody knows any more, which ends every pass
    /// of it. A store that cannot be written keeps them, as after any other failure.
    pub(super) fn mark_red_unknown(&self, target: &str) {
        let _ = self.take_back(target, Why::Red(self.invocation));
    }

    /// Ends every pass of `target`.
    pub(super) fn take_back(&self, target: &str, why: Why<'_>) -> Result<Distrust, Unkeyable> {
        self.graph_withdraw(target);
        self.store.take_back(target, why)
    }

    /// The start of a target ends the pass that this run found and does not reuse. One that found
    /// no pass has none to end.
    fn mark_start(&mut self, target: &str) -> bool {
        if self.audit {
            return true;
        }
        let always = self.always_runs(target).then(|| self.always_failed(target));
        let passes = self.store.passes(&self.loaded.root, self.invocation);
        let Some(pending) = self.pending.get_mut(target) else {
            if let Some(failed) = &always {
                passes.start([], failed, Within::Checkout);
            }
            return always.is_some();
        };
        let choice = &mut pending.choice;
        let keys = std::iter::once(&mut choice.key).chain(&mut choice.grouped);
        if let Some(failed) = &always {
            passes.start(keys, failed, Within::Checkout);
        } else if choice.matched {
            passes.start(keys, &choice.failed, Within::Project);
        }
        true
    }
}
