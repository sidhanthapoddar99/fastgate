//! A pass whose run created ignored files that its config says the run writes.

use super::{Pending, Run, snapshot::Snapshot};
use crate::session::TargetReport;
use fastgate_cache::declared::Created;
use fastgate_cache::ordinary::VerdictKey;

impl Run<'_> {
    /// The key that the look `after` makes, when the run created counted ignored files and the
    /// config says that it writes each of them. The next run's look finds them as the run left
    /// them, so it makes that key, and the pass is stored under it too. Only the key of what the
    /// run makes alone takes it, not that of the whole target or of a group's build.
    pub(super) fn created_key(
        &self,
        (target, pending): (&TargetReport, &Pending),
        (created, after): (Created, &Snapshot),
    ) -> Option<VerdictKey> {
        if created != Created::Declared || pending.choice.more || target.build_mode == Some("group")
        {
            return None;
        }
        let keys = self.keys(&target.name, &pending.environment, after)?;
        // Another run may have failed over the created files while this one ran.
        let known = self.store.knows_marks(&pending.choice.key, &keys.own);
        known.then_some(keys.own)
    }
}
