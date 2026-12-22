//! What a run remembers of a target so that no older pass outlives it.
//!
//! One question decides for each target: did this run look its pass up? If it did, and starts the
//! target although a pass matches, the run has the last word on those files. The start ends the
//! pass, whatever becomes of the run then, any end but a green one ends it once more, and a green
//! end stores a new one, unless another run was red or started it meanwhile. If it did not look, as
//! under a filter, the start says nothing: such a run keeps no pass, so a green end would cost the
//! next run the whole target. Any end but a green one then ends the passes over the files as they
//! are at that moment, and every pass of the target when one of its files changed since the run
//! began.
//!
//! One limit is accepted: a run that did not look and is stopped after a failed case, but before
//! its target ended, leaves the older pass, which stands on a green run of its own.

use super::Run;

/// What a run remembers about a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Its first process is about to start.
    Start,
    /// It ended, and not green.
    Red,
}

impl Run<'_> {
    /// Remembers `mark` of `target` under the key that this run looked its pass up with, and says
    /// whether it could: a run that did not look `target` up has none, unless the target always
    /// runs. A read audit leaves the store as it is.
    ///
    /// The start of a target ends the pass that this run found and does not reuse. One that found
    /// no pass has none to end.
    pub fn mark(&mut self, target: &str, mark: Mark) -> bool {
        if self.audit {
            return true;
        }
        let always = self.always_runs(target).then(|| self.always_failed(target));
        let pending = self.pending.get_mut(target);
        if mark == Mark::Red {
            let looked = pending.map(|pending| &pending.failed);
            let failed = always.as_ref().or(looked);
            failed.inspect(|failed| self.store.remember_failure(failed, self.run_id));
            return failed.is_some();
        }
        let Some(pending) = pending else {
            if let Some(failed) = &always {
                let of = (failed, self.loaded.root.as_path());
                self.store.remember_start([], of, self.run_id);
            }
            return always.is_some();
        };
        let keys = std::iter::once(&mut pending.key).chain(&mut pending.grouped);
        match &always {
            Some(failed) => {
                let of = (failed, self.loaded.root.as_path());
                self.store.remember_start(keys, of, self.run_id);
            }
            None if !pending.missed => {
                self.store
                    .remember_shared_start(keys, &pending.failed, self.run_id);
            }
            None => {}
        }
        true
    }
}
