//! A pass whose run created ignored files that its config says the run writes.

use super::{Pending, Run, snapshot::Snapshot};
use crate::session::TargetReport;
use fastgate_cache::declared::Created;
use fastgate_cache::input::InputStamp;
use fastgate_cache::ordinary::VerdictPass;

impl Run<'_> {
    /// Stores `pass` also under the key that the look `after` makes, when the run created counted
    /// ignored files and the config says that it writes each of them. The next run's look finds
    /// them as the run left them, so it makes that key and reuses the pass. Only the key of what
    /// the run makes alone takes it, not that of the whole target or of a group's build. Says
    /// whether the pass now stands under that key, so the next run reuses it.
    pub(super) fn remember_created(
        &self,
        (target, pending): (&TargetReport, &Pending),
        (created, after): (Created, &Snapshot),
        (pass, artifacts): (&VerdictPass, &[InputStamp]),
    ) -> bool {
        if created != Created::Declared || pending.more || target.build_mode == Some("group") {
            return false;
        }
        let Some(keys) = self.keys(&target.name, &pending.environment, after) else {
            return false;
        };
        if keys.own.selector == pending.key.selector {
            return true;
        }
        // A pass lost here costs the next run its reuse and never an answer.
        let stored = self.store.remember_verdict(
            &self.loaded.root,
            &pending.attempt,
            &keys.own,
            pass.clone(),
            artifacts.to_vec(),
        );
        stored.is_ok()
    }
}
