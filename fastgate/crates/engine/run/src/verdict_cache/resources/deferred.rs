//! The pass of a target that borrows a service, which its owner publishes once the service ended.

use super::super::{Asked, Pending, Run};
use fastgate_cache::ordinary::{Results, counted::Record};
use std::path::Path;

fn returned(target: &str) -> String {
    format!("returned service\0{target}")
}

/// A private proof. Only a clean service end allows another look at its inputs.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct DeferredPass {
    snapshot: String,
    target: String,
    /// What the pass counts, for one of the whole target.
    record: Option<Box<Record>>,
    /// The same green for the run graph, in the graph's own bytes, when the machine keeps one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    row: Option<Vec<u8>>,
}

impl DeferredPass {
    pub(in crate::verdict_cache) const WAITING: &str =
        "fastgate checks the shared service before storing the pass";

    /// The last worker could only describe what it had handed to the owner.
    pub fn explain_stop(store: &Results, root: &Path, target: &str, why: &mut String) {
        if let Some(earlier) = why.strip_suffix(Self::WAITING)
            && store.records(root).get::<Self>(&returned(target)).is_some()
        {
            why.truncate(earlier.len());
            why.push_str(
                "the run stopped before the pass could be stored. Fastgate verified the service \
                 cleanup. The next run will check the inputs again",
            );
        }
    }

    /// An interrupted process cannot start tools for a fresh snapshot.
    /// Save the proof of a clean end for the next ordinary lookup.
    pub fn returned(&self, store: &Results, root: &Path) {
        if self.row.is_some() {
            let _ = store.records(root).keep(&returned(&self.target), self);
        }
    }

    /// Takes the row of `target` along that waits with its pass.
    pub(in crate::verdict_cache) fn waits_with(&mut self, target: &str, row: Option<Vec<u8>>) {
        if self.target == target {
            self.row = row;
        }
    }
}

impl std::fmt::Debug for DeferredPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeferredPass")
    }
}

impl Run<'_> {
    pub(in crate::verdict_cache) fn borrows(&self, target: &str) -> bool {
        self.languages.resources.is_some_and(|(loaded, grant)| {
            loaded.config.runs.get(target).is_some_and(|run| {
                loaded
                    .resource_closure(&run.resources)
                    .iter()
                    .any(|name| grant.borrowed(name).is_some())
            })
        })
    }

    pub(in crate::verdict_cache) fn defer(&mut self, pending: &Pending, record: Option<Record>) {
        self.resources.deferred = Some(DeferredPass {
            snapshot: pending.before.key().to_owned(),
            target: pending.choice.failed.target().to_owned(),
            record: record.map(Box::new),
            row: None,
        });
    }

    /// A service can outlive its first consumer. Recheck the evidence once
    /// for the batch after all owners have reported successful retirement.
    pub fn publish_retired(mut self, jobs: Vec<(Asked, DeferredPass)>) {
        if jobs.is_empty() {
            return;
        }
        let asked: Vec<Asked> = jobs.iter().map(|(ask, _)| ask.clone()).collect();
        let snapshots = self.snapshots(&asked);
        for ((target, _), proof) in jobs {
            if let Some(snapshot) = snapshots.get(&target) {
                self.confirm_borrower(&target, snapshot, proof);
            }
        }
    }

    pub(in crate::verdict_cache) fn returned_borrower(&self, target: &str, snapshot: &str) {
        if self.audit || self.loaded.config.runs[target].resources.is_empty() {
            return;
        }
        let notes = self.store.records(&self.loaded.root);
        if let Some(proof) = notes.take(&returned(target)) {
            self.confirm_borrower(target, snapshot, proof);
        }
    }

    fn confirm_borrower(&self, target: &str, snapshot: &str, proof: DeferredPass) {
        if proof.target == target
            && proof.snapshot == snapshot
            && let Some(row) = proof.row
        {
            let _ = self.keep_counted(target, proof.record.as_deref(), || {
                self.graph_word(Some(row));
                Some(())
            });
        }
    }
}
