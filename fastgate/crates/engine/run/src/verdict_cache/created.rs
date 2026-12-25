//! A pass whose run created ignored files that its config says the run writes.

use super::{Choice, Pending, Run, snapshot::Snapshot};
use crate::session::TargetReport;
use fastgate_cache::declared::Created;
use fastgate_cache::ordinary::{PassKeys, VerdictKey};

/// The keys of a target over the files that its run left.
pub(super) struct CreatedKeys {
    pub(super) pass: VerdictKey,
    failed: VerdictKey,
}

impl CreatedKeys {
    pub(super) fn keys(&self) -> PassKeys<'_> {
        PassKeys {
            pass: &self.pass,
            failed: &self.failed,
        }
    }

    /// What the target would have been looked up with over the files that its run left. `found` is
    /// what it was looked up with.
    pub(super) fn choice(&self, found: &Choice) -> Choice {
        Choice {
            key: self.pass.clone(),
            grouped: None,
            failed: self.failed.clone(),
            sampled: None,
            ..found.clone()
        }
    }
}

impl Run<'_> {
    /// The key that the look `after` makes, when the run created counted ignored files and the
    /// config says that it writes each of them. The next run's look finds them as the run left
    /// them, so it makes that key, and the pass is stored under it too. Only the key of what the
    /// run makes alone takes it, not that of a group's build.
    pub(super) fn created_key(
        &self,
        (target, pending): (&TargetReport, &Pending),
        (created, after): (Created, &Snapshot),
    ) -> Option<CreatedKeys> {
        if created != Created::Declared || matches!(target.build_mode, Some("group" | "whole")) {
            return None;
        }
        let keys = self.keys(&target.name, &pending.environment, after)?;
        // Another run may have failed over the created files while this one ran.
        let pass = keys.own.alone;
        let known = pass.marks_stand_in(&pending.choice.key);
        known.then_some(CreatedKeys {
            pass,
            failed: keys.failed,
        })
    }
}
