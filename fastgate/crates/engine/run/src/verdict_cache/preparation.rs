//! A recipe may observe a transient file which even a content hash cannot show.
//! Keep the revision evidence in the coordinator and send each worker only its seal.
use super::{Run, Snapshot, around};
use fastgate_cache::declared::Preparation;
use fastgate_cache::ordinary::{PreparationChange, PreparationOutcome};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub struct Revision {
    pub snapshot: String,
    pub paths: Preparation,
}

pub type Revisions = BTreeMap<String, Option<Revision>>;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Seal {
    pub folders: Option<[u8; 32]>,
    pub change: Option<PreparationChange>,
}

impl Seal {
    pub fn blocked(&self) -> bool {
        self.change
            .as_ref()
            .is_some_and(|note| note.outcome != PreparationOutcome::Retried)
    }
}

impl Run<'_> {
    /// Only the coordinator and a prepared worker need the extra directory stamps.
    pub fn capture_preparation(&mut self) {
        self.revisions = Some(Revisions::new());
    }

    pub fn take_preparation(&mut self) -> Revisions {
        self.revisions
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Register expected leaves before taking the listing. A failed
    /// listing never reaches the per-target snapshot callbacks.
    pub fn requires_preparation(&self, target: &str) -> bool {
        self.permits(target)
            && !self
                .contracts
                .uncommitted(self.loaded, &self.place.repo, target)
    }

    pub(super) fn observe_preparation(&mut self, target: &str, before: Option<&Snapshot>) {
        let Some(rows) = self.revisions.as_mut() else {
            return;
        };
        let config = &self.loaded.config;
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        if around::steps(config, above, &config.runs[target]).is_empty() {
            return;
        }
        // An uncommitted boundary disables caching from the outset. It
        // cannot supply a reusable verdict or require a snapshot handoff.
        if before.is_none()
            && self
                .contracts
                .uncommitted(self.loaded, &self.place.repo, target)
        {
            return;
        }
        let row = before.and_then(|before| {
            Some(Revision {
                snapshot: before.digest().into(),
                paths: before.inputs().preparation().ok()?,
            })
        });
        rows.insert(target.to_owned(), row);
    }

    pub(crate) fn expect_preparation(&mut self, target: &str, seal: &Seal) {
        if let Some(change) = &seal.change {
            self.preparation.insert(target.into(), change.clone());
        }
        if seal.folders.is_some() {
            self.capture_preparation();
        }
    }

    pub(crate) fn confirms(&self, target: &str, seal: &Seal) -> bool {
        if seal.blocked() {
            return false;
        }
        let Some(expected) = seal.folders else {
            return false;
        };
        self.revisions
            .as_ref()
            .and_then(|rows| rows.get(target))
            .and_then(Option::as_ref)
            .is_some_and(|row| row.paths.digest() == expected)
    }
}
