//! The pass of a target that borrows a service, which its owner publishes once the service ended.

use super::super::{Asked, Pending, Run};
use fastgate_cache::ordinary::counted::Record;

/// Only the owner can publish a borrowing worker's pass. Until retirement
/// the proof travels in the private worker report, never in the store.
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
            if proof.target == target
                && snapshots.get(&target) == Some(&proof.snapshot)
                && let Some(row) = proof.row
            {
                let _ = self.keep_counted(&target, proof.record.as_deref(), || {
                    self.graph_word(Some(row));
                    Some(())
                });
            }
        }
    }
}
