//! The checks that run although nobody looked for their pass, in the note that outlives this worker.

use super::reuse::Scoped;
use crate::commands::open_ends::OpenEnds;
use fastgate_diag::findings::{Status, UnitResult};
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

pub(super) struct Open<'a> {
    ends: OpenEnds<'a>,
    /// The command, of which a gate runs several under one lease.
    kind: &'a str,
    /// Each check, and whether it ended without a clean verdict.
    checks: Mutex<BTreeMap<&'a str, bool>>,
}

impl<'a> Open<'a> {
    pub(super) fn start(
        scope: Scoped<'a>,
        kind: &'a str,
        checks: impl Iterator<Item = &'a str>,
    ) -> Self {
        let open = Self {
            ends: scope.open_ends(),
            kind,
            checks: Mutex::new(checks.map(|name| (name, false)).collect()),
        };
        open.write(|_| true);
        open
    }

    /// Notes that `unit` ended, which answers for its `twins` too.
    pub(super) fn ended(&self, unit: &UnitResult, twins: &BTreeMap<&str, &str>) {
        if unit.status() == Status::Passed {
            return;
        }
        self.write(|checks| {
            let mut found = false;
            for (name, failed) in checks {
                if *name == unit.name() || twins.get(name) == Some(&unit.name()) {
                    found = true;
                    *failed = true;
                }
            }
            found
        });
    }

    /// Writes the note again when `change` says that it has to.
    fn write(&self, change: impl FnOnce(&mut BTreeMap<&'a str, bool>) -> bool) {
        let mut checks = self.checks.lock().unwrap_or_else(PoisonError::into_inner);
        if change(&mut checks) && !checks.is_empty() {
            self.ends.note(self.kind, &checks);
        }
    }

    /// The end of every check is settled.
    pub(super) fn close(self) {
        let checks = self.checks.into_inner();
        if !checks.unwrap_or_else(PoisonError::into_inner).is_empty() {
            self.ends.close(self.kind);
        }
    }
}
