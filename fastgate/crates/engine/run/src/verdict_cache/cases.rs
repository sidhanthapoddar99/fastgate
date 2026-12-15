//! The cases of a target that keep their result when the target as a whole has no pass.

use super::decide::case_rate;
use super::snapshot::Snapshot;
use super::{Pending, Run};
use crate::records::{Ledger, Wrong};
use crate::session::run_redactor;
use fastgate_cache::ordinary::Place;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::{Reuse, RunKind};
use std::sync::Arc;

impl Run<'_> {
    /// What is known of each case of `target`, for a run that looked the target up and starts it.
    /// `None` where no case can keep its result: for a runner that does not start each case in a
    /// process of its own, a target whose cases share a database, and one that runs to check its
    /// stored pass.
    pub(crate) fn case_records(&mut self, target: &str) -> Option<Arc<Ledger>> {
        let run = self.scoped.get(target);
        let run = run.or_else(|| self.loaded.config.runs.get(target))?;
        let alone = matches!(&run.kind, RunKind::Rust(rust) if rust.database.is_none());
        if !alone || self.shadow.is_some() || self.loaded.config.reuse != Reuse::Opened {
            return None;
        }
        let rate = case_rate(self.checks);
        let (store, root) = (&self.store, &self.loaded.root);
        let pending = self.pending.get_mut(target)?;
        if pending.sampled.is_some() || !store.confirm_verdict(&pending.attempt) {
            return None;
        }
        let toolchain = pending.before.toolchain_digest();
        let parts = &pending.key.parts;
        let base = [
            ("environment", parts.get("environment")?.as_str()),
            ("platform", parts.get("platform")?.as_str()),
            ("toolchain", &toolchain),
        ];
        let held = store.opened(target, Place::Checkout(root), &base);
        let files = Arc::clone(&pending.before.files);
        let ledger = Arc::new(Ledger::new(files, held, (rate, run.budget)));
        pending.cases = Some(Arc::clone(&ledger));
        Some(ledger)
    }

    /// Stores what the run learned of the cases of `target`, whose command has ended.
    pub(super) fn keep_cases(&mut self, target: &str, pending: &mut Pending, after: &Snapshot) {
        let ledger = pending.cases.take().and_then(Arc::into_inner);
        let same = pending.before.toolchain_digest() == after.toolchain_digest();
        let Some(ledger) = ledger.filter(|_| same) else {
            return;
        };
        let wrong = ledger.keep(self.run_id, &after.files);
        let Some(Wrong { case, origin }) = wrong.first() else {
            return;
        };
        let reason = "a case failed although nothing that it opened had changed";
        let said = match self.store.distrust_verdict(&pending.attempt, reason) {
            Ok(_) => "fastgate deleted every stored result of the target",
            Err(_) => {
                "The stored results could not be deleted. Run with `--no-cache` until the cache \
                 folder can be written"
            }
        };
        let shown = run_redactor(&self.loaded.config, None).apply(case);
        self.wrong.push(Diagnostic::warning(
            &code::STORED_PASS_WRONG,
            format!(
                "`{shown}` of `{target}` ran fresh to check its result from run {origin}, and it \
                 failed. {said}"
            ),
        ));
    }
}
