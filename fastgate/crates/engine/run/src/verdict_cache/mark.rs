//! What a run remembers of a target so that no older pass outlives it.
//!
//! One question decides for each target: did this run look its pass up? If it did, and starts the
//! target although a pass matches, the run has the last word on those files. The start ends the
//! pass, whatever becomes of the run then, any end but a green one ends it once more, and a green
//! end stores a new one, unless another run was red or started it meanwhile. A recipe, a build or
//! another program can write an input after the look and before the test reads it, so an end that
//! is not green ends the passes over the files as they are then too. A pass can also rest on a file
//! beside the key, such as an ignored file that a test opens. It goes whatever that file is at both
//! looks, because the file can have been the pass's own while the test read it.
//!
//! A run that looked also has a [`Block`] for each target, from before its first process until its end.
//! While the run holds it, the older passes still answer other runs. Once the run is gone, or a case
//! was red and no mark says so yet, they do not. So a run of some cases that is killed at once leaves
//! no older pass over the same files either, and neither does one on a full disk.
//!
//! A unit that several targets of a run have as a part ends once for each of them, also in workers
//! of their own. Red once in a run is red: the mark of a red end names the run, and no green end of
//! that run stores a pass over the same files.
//!
//! If it did not look, the start says nothing: such a run keeps no pass, so a green end would cost
//! the next run the whole target. Any end but a green one then ends the passes over the files as
//! they are at that moment, and every pass of the target when one of its files was written since
//! the target began. Such a run has no block either, so its first red case does the same before
//! anyone is told of it. The start of a run that a filter keeps to some cases says nothing either,
//! because a green end of them brings no new pass of the whole target. Its red end is like that of
//! any run that looked. Both can be gone before their target ended. So they note that the target
//! runs and whether a case of it failed, and the process that outlives them ends the pass unless
//! only a stop ended the target.
//!
//! Five limits are accepted. Four are of a run that did not look:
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

use super::{Pending, Run, Snapshot};
use crate::session::{TargetReport, ended_red};
use fastgate_cache::Unkeyable;
use fastgate_cache::ordinary::{Block, Distrust, Outlives, VerdictKey, Why, Within};
use fastgate_diag::{Diagnostic, codes::run::PASS_NOT_WITHDRAWN};
use std::collections::BTreeSet;
use std::time::SystemTime;

/// What a run remembers about a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Its first process is about to start.
    Start,
    /// A case of it failed, and it still runs. Where no block of the run ends the older passes, this
    /// does, and `since` is when the target began. Whoever is told of the case hears of it after that.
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
        let some_cases = self.filters.on(target).is_some() && !self.always_runs(target);
        if mark == Mark::Start {
            self.graph_start(target);
        }
        match mark {
            Mark::Start | Mark::Failing { .. } | Mark::Kept if some_cases => false,
            Mark::Start => self.mark_start(target),
            // The start of a target that was looked up says all of it.
            Mark::Failing { .. } | Mark::Kept => self.pending.contains_key(target),
            Mark::Red { .. } => self.mark_red(target, None),
        }
    }

    /// The block of an attempt at `target`, which the caller holds from before the first process until
    /// the end, or until a case is red. `None` when this run did not look `target` up, and when the
    /// store takes no block.
    pub fn block(&self, target: &str) -> Option<Block> {
        let failed = self.failed_key(target).filter(|_| !self.audit)?;
        self.passes().block(&failed)
    }

    /// Remembers the red end of an attempt at `target` with the block `block`, and says whether it
    /// could: a run that did not look `target` up has no key for it, and a store in which nothing can
    /// be written or deleted keeps the older passes.
    pub fn mark_red(&mut self, target: &str, block: Option<Block>) -> bool {
        if self.audit {
            return true;
        }
        let Some(failed) = self.failed_key(target) else {
            return false;
        };
        if !self.always_runs(target) {
            return self.fail(target, &failed, block);
        }
        // An always-run target keeps its last green in the graph for a whole gate's 24-hour reuse,
        // so withdraw it here instead of writing a file-keyed red mark.
        let marked = self.passes().fail(&failed, block);
        self.graph_withdraw(target);
        self.tell_end(target, marked)
    }

    /// Remembers a failure of `target` under the key `failed`, and says whether its older passes are
    /// ended.
    pub(super) fn fail(&mut self, target: &str, failed: &VerdictKey, block: Option<Block>) -> bool {
        let marked = self.passes().fail(failed, block);
        self.graph_red(target, failed);
        self.tell_end(target, marked)
    }

    /// What a failure of `target` is remembered under. `None` when the run did not look it up.
    fn failed_key(&self, target: &str) -> Option<VerdictKey> {
        if self.always_runs(target) {
            return Some(self.always_failed(target));
        }
        let pending = self.pending.get(target);
        pending.map(|pending| pending.choice.failed.clone())
    }

    /// Tells a person when an older pass of `target` can come back after `marked`, the end of its
    /// passes, and says whether they are ended now. One that the disk did not confirm is.
    pub(super) fn tell_end(&mut self, target: &str, marked: Result<(), Outlives>) -> bool {
        if let Err(why) = marked {
            self.tell_once(why.why(target));
        }
        marked != Err(Outlives::NothingWorked)
    }

    fn tell_once(&mut self, cause: String) {
        if !self.wrong.iter().any(|said| said.cause == cause) {
            let said = Diagnostic::warning(&PASS_NOT_WITHDRAWN, cause);
            self.wrong.push(said);
        }
    }

    /// Tells once that the store takes no block, so that no pass answered this run.
    pub(super) fn tell_no_blocks(&mut self) {
        // The process that the user started looks before its workers do.
        if self.store.takes_nothing() && self.invocation == self.run_id && !self.selecting {
            let cause = "no stored pass was used, because the store of passes takes no new file, such \
                         as on a full disk, so a failure could not end a pass there";
            self.tell_once(cause.to_owned());
        }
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
        &mut self,
        target: &str,
        pending: &Pending,
        after: Result<&Snapshot, &Unkeyable>,
    ) -> bool {
        let now = after.ok();
        let now = now.and_then(|after| self.keys(target, &pending.environment, after));
        match now {
            Some(now) if now.failed.selector == pending.choice.failed.selector => return true,
            Some(now) => _ = self.fail(target, &now.failed, None),
            None => _ = self.mark_red_unknown(target),
        }
        false
    }

    /// Remembers a red end of `target` over files that nobody knows any more, which ends every pass
    /// of it, and says whether that worked.
    pub(super) fn mark_red_unknown(&mut self, target: &str) -> bool {
        // The mark comes first, here and below: with it alone no result from before answers, also
        // none in the graph.
        let ended = self.store.end_all(target, self.invocation);
        self.graph_withdraw(target);
        self.tell_end(target, ended)
    }

    /// Ends every pass of `target`.
    pub(super) fn take_back(&self, target: &str, why: Why<'_>) -> Result<Distrust, Unkeyable> {
        let taken = self.store.take_back(target, why);
        self.graph_withdraw(target);
        taken
    }

    /// The start of a target ends the pass that this run found and does not reuse. One that found
    /// no pass has none to end.
    fn mark_start(&mut self, target: &str) -> bool {
        if self.audit {
            return true;
        }
        let always = self.always_runs(target).then(|| self.always_failed(target));
        let passes = self.store.passes(&self.loaded.root, self.invocation);
        let mut choice = self.pending.get_mut(target).map(|found| &mut found.choice);
        let looked = choice.is_some();
        let found =
            (choice.as_ref()).and_then(|choice| choice.matched.then(|| choice.failed.clone()));
        let keys = (choice.iter_mut())
            .flat_map(|choice| std::iter::once(&mut choice.key).chain(&mut choice.grouped));
        let started = match (&always, &found) {
            (Some(failed), _) => passes.start(keys, failed, Within::Checkout),
            (None, Some(failed)) => passes.start(keys, failed, Within::Project),
            (None, None) => Ok(()),
        };
        self.tell_end(target, started);
        looked || always.is_some()
    }
}
