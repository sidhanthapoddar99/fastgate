//! What a run tells of its decision about a target, for a later look at the runs. It decides nothing
//! itself. It reads no file and asks no tool, because it says only what the decision held anyway.

use super::{Pending, Run, compiled::Extras, graph::LOG};
use crate::session::TargetReport;
use crate::verdict::{CaseStatus, TargetStatus};
use fastgate_cache::Unkeyable;
use fastgate_cache::ordinary::VerdictKey;
use fastgate_diag::codes::run::TARGET_FAILED;

impl Run<'_> {
    /// The work of `target`, whose failure is remembered under the key `failed`. That of a target
    /// that always runs names no file, so it says nothing of its work.
    pub(super) fn work(&self, target: &str, failed: &VerdictKey) -> Option<i64> {
        (!self.always_runs(target)).then(|| self.store.work(failed))
    }

    /// Keeps why `target` is not looked up, although the key `failed` says what its work is.
    pub(super) fn refuse_known(&mut self, target: String, why: String, failed: &VerdictKey) {
        let work = self.work(&target, failed);
        let mut note = super::fresh(why);
        note.told.work = work;
        self.decisions.insert(target, (None, note));
    }

    /// Tells what the result of `target` rests on beside the files of its key, which stood still
    /// while it ran: the `extras` that its build read, and what its tests opened. `proved` says that
    /// it proved a pass, whose stamps are all of that.
    pub(super) fn tell_evidence(
        &mut self,
        target: &TargetReport,
        pending: &Pending,
        (extras, proved): (Option<&Extras>, bool),
    ) {
        if !proved && !self.names_all(target, pending) {
            return;
        }
        let built = extras.into_iter().flat_map(|extras| &extras.stamps);
        let stamps = built.chain(&pending.observed);
        let evidence = self.store.evidence(&self.loaded.root, stamps);
        if let Some((_, note)) = self.decisions.get_mut(&target.name) {
            note.told.evidence = Some(evidence);
        }
    }

    /// Whether the report of `target`, which proved no pass, names all that a pass would have
    /// checked. A build that failed does not say what else it would have read, and neither does a
    /// check whose tool broke off, and no file that a test opened is read after a red run.
    pub(super) fn names_all(&self, target: &TargetReport, pending: &Pending) -> bool {
        let red = || target.cases.iter().any(|c| c.status == CaseStatus::Failed);
        let mut said = target.diagnostics.iter();
        let mut unbuilt = || said.any(|said| said.code.id == TARGET_FAILED.id);
        let is_check = self.checked.contains_key(&target.name);
        match target.status {
            TargetStatus::Failed if is_check => self.coverage.contains_key(&target.name),
            TargetStatus::Failed => !pending.unread && red() && !unbuilt(),
            TargetStatus::Passed => !is_check,
            TargetStatus::NotRun | TargetStatus::NoTests => false,
        }
    }

    /// Tells what became of the pass of `target`, which ended. `said` is what its note got to say of
    /// it, and `None` where the run had no look at it to end.
    pub(super) fn tell_kept(&mut self, target: &TargetReport, said: Option<String>) {
        let stored = self.stored.contains(&target.name);
        // Its owner stores the pass once the service that the target borrowed has ended, or not.
        let awaits = self.resources.deferred.is_some() && self.borrows(&target.name);
        let Some((_, note)) = self.decisions.get_mut(&target.name) else {
            return;
        };
        let kept = match target.status {
            TargetStatus::Failed => {
                Err("the target was red once in this run, so its pass is not stored".to_owned())
            }
            TargetStatus::Passed if target.reused.is_some() || awaits => return,
            TargetStatus::Passed if stored => {
                note.built_with.clone_from(&target.built_with);
                Ok(())
            }
            // An earlier end of the same target in this run took the look, and says it for both.
            TargetStatus::Passed if said.is_none() && note.told.kept.is_some() => return,
            TargetStatus::Passed => Err(said.unwrap_or_else(|| note.why.clone())),
            TargetStatus::NotRun | TargetStatus::NoTests => return,
        };
        note.told.kept = Some(kept);
    }

    /// Why the report of `target` proves no pass.
    pub(super) fn unproved(&self, target: &TargetReport) -> &'static str {
        let again = || target.cases.iter().any(|it| !it.result.shows_no_retry());
        match target.status {
            TargetStatus::Failed => "it failed, so no pass is stored",
            TargetStatus::NotRun => "it did not run to its end, so no pass is stored",
            TargetStatus::NoTests => "it has no test to run, so no pass is stored",
            TargetStatus::Passed if self.coverage.get(&target.name).is_some_and(|c| c.findings) => {
                "it passed and will run to show its findings again, so no pass is stored"
            }
            TargetStatus::Passed if self.checked.contains_key(&target.name) => {
                "its report does not name the files that it covered, so no pass is stored"
            }
            TargetStatus::Passed if again() => {
                "a test passed only when it was tried again, so no pass is stored"
            }
            TargetStatus::Passed => {
                "its report does not show that each test passed on its first try, so no pass is stored"
            }
        }
    }

    /// Why the graph gets no row of the green run of `target`, so that no pass is stored.
    pub(super) fn unrecorded(&self, target: &str) -> Unkeyable {
        let told = self.decisions.get(target).map(|(_, note)| &note.told.graph);
        Unkeyable::new(match told {
            Some(Some(Err(why))) => format!("the result could not be recorded: {why}"),
            _ => format!("the result could not be recorded. `{LOG}` in the run's folder says why"),
        })
    }
}

impl Run<'_> {
    /// Compare the two existing snapshots only on a failure that lost its input check.
    /// A timestamp alone cannot show that the failing case ran against different code.
    pub(super) fn tell_edits(
        &mut self,
        target: &str,
        before: &super::Snapshot,
        after: &super::Snapshot,
    ) {
        use super::{SharedChange, StaleSharedBuild, shown_changes};
        use std::path::{Path, PathBuf};

        let (before, after) = (before.inputs(), after.inputs());
        let changed: Vec<PathBuf> = before
            .edited_counted(after)
            .into_iter()
            .map(PathBuf::from)
            .collect();
        if changed.is_empty() {
            return;
        }
        let (files, unnamed) = shown_changes(changed, |path: &Path| self.visible_ignored(path));
        let stale = StaleSharedBuild {
            change: SharedChange::Files,
            files,
            unnamed,
        };
        self.stale_shared_build.push((target.to_owned(), stale));
    }
}
