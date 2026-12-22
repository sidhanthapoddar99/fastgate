//! A pass whose run created ignored files that its config says the run writes.

use super::{Pending, Run, snapshot::Snapshot};
use crate::session::TargetReport;
use fastgate_cache::declared::Created;
use fastgate_cache::input::InputStamp;
use fastgate_cache::ordinary::{VerdictKey, VerdictPass};

impl Run<'_> {
    /// Stores `pass` also under the key that the look `after` makes, when the run created counted
    /// ignored files and the config says that it writes each of them. The next run's look finds
    /// them as the run left them, so it makes that key and reuses the pass. Only the key of what
    /// the run makes alone takes it, not that of the whole target or of a group's build. Returns
    /// the stored key so its evidence comes from the same snapshot.
    pub(super) fn remember_created(
        &self,
        (target, pending): (&TargetReport, &Pending),
        (created, after): (Created, &Snapshot),
        (pass, artifacts): (&VerdictPass, &[InputStamp]),
    ) -> Option<VerdictKey> {
        if created != Created::Declared || pending.choice.more || target.build_mode == Some("group")
        {
            return None;
        }
        let keys = self.keys(&target.name, &pending.environment, after)?;
        // Another run may have failed over the created files while this one ran.
        if !self.store.knows_marks(&pending.choice.key, &keys.own) {
            return None;
        }
        if keys.own.selector == pending.choice.key.selector {
            return Some(keys.own);
        }
        // A pass lost here costs the next run its reuse and never an answer.
        let stored = self.store.remember_verdict(
            &self.loaded.root,
            &pending.attempt,
            &keys.own,
            pass.clone(),
            artifacts.to_vec(),
        );
        stored.ok().map(|_| keys.own)
    }
}
