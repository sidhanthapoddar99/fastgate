//! What a run remembers of a target so that no older pass outlives it.
//!
//! One question decides for each target: did this run look its pass up? If it did, and starts the
//! target although a pass matches, the run has the last word on those files. The start ends the
//! pass, whatever becomes of the run then, any end but a green one ends it once more, and a green
//! end stores a new one, unless another run was red or started it meanwhile. A pass that the run
//! found but could not use, because a file beside the key had moved, is over other files and stays,
//! so it answers again when that file is put back. If it did not look, as
//! under a filter, the start says nothing: such a run keeps no pass, so a green end would cost the
//! next run the whole target. Any end but a green one then ends the passes over the files as they
//! are at that moment, and every pass of the target when one of its files was written since the
//! target began.
//!
//! Five limits are accepted. Four are of a run that did not look:
//! - One that is stopped before its target ended leaves the older pass, which stands on a green run
//!   of its own. The stop can come from the user, from another target's failure or from a shared
//!   service that died.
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
//! The fifth is of any run. The store deletes its oldest entries when it is over its size limit,
//! the marks among them. A mark that is written and deleted while another run of the target is
//! under way does not reach that run. It takes a full store of newer passes, or a checkout whose
//! limit keeps none.

use super::Run;
use std::time::SystemTime;

/// What a run remembers about a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Its first process is about to start.
    Start,
    /// It ended, and not green. It began at the time `since`, or with the run when there is none.
    Red { since: Option<SystemTime> },
}

impl Run<'_> {
    /// Remembers `mark` of `target` under the key that this run looked its pass up with, and says
    /// whether it could: a run that did not look `target` up has none, unless the target always
    /// runs. A read audit leaves the store as it is.
    pub fn mark(&mut self, target: &str, mark: Mark) -> bool {
        match mark {
            Mark::Start => self.mark_start(target),
            Mark::Red { .. } => self.mark_red(target),
        }
    }

    pub fn mark_red(&self, target: &str) -> bool {
        if self.audit {
            return true;
        }
        if self.always_runs(target) {
            self.store
                .remember_failure(&self.always_failed(target), self.run_id);
            return true;
        }
        let Some(pending) = self.pending.get(target) else {
            return false;
        };
        // A pass that matched is over these very files.
        let keys = std::iter::once(&pending.key).chain(&pending.grouped);
        let keys = keys.filter(|_| !pending.matched);
        let at = (self.loaded.root.as_path(), pending.looked);
        self.store
            .remember_failure_beside(keys, &pending.failed, at, self.run_id);
        true
    }

    /// The start of a target ends the pass that this run found and does not reuse. One that found
    /// no pass has none to end.
    fn mark_start(&mut self, target: &str) -> bool {
        if self.audit {
            return true;
        }
        let always = self.always_runs(target).then(|| self.always_failed(target));
        let root = self.loaded.root.as_path();
        let Some(pending) = self.pending.get_mut(target) else {
            if let Some(failed) = &always {
                self.store.remember_start([], (failed, root), self.run_id);
            }
            return always.is_some();
        };
        let keys = std::iter::once(&mut pending.key).chain(&mut pending.grouped);
        if let Some(failed) = &always {
            self.store.remember_start(keys, (failed, root), self.run_id);
        } else if pending.matched {
            self.store
                .remember_shared_start(keys, &pending.failed, self.run_id);
        }
        true
    }
}
