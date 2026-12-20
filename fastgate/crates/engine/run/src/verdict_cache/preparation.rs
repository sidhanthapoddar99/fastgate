//! A recipe may observe a transient file which even a content hash cannot show.
//! A worker always decides from the full digest. It opens a diagnostic
//! index only after a mismatch, to name current inputs in the refusal.
use super::{Run, SealedFile, Snapshot, around};
use fastgate_base::fs::claimed::Claimed;
use fastgate_cache::declared::Preparation;
use fastgate_cache::ordinary::{PreparationChange, PreparationOutcome};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub struct Revision {
    pub snapshot: String,
    pub paths: std::sync::Arc<Preparation>,
}

impl Revision {
    /// Whether `after` holds the same inputs across the steps, where a folder whose stamp moved
    /// only through an entry the pass does not count still holds them.
    pub fn settled(&self, after: &Self) -> bool {
        self.snapshot == after.snapshot && self.paths.settled(&after.paths)
    }
}

pub type Revisions = BTreeMap<String, Option<Revision>>;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Seal {
    pub folders: Option<[u8; 32]>,
    pub change: Option<PreparationChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    details: Option<SealedFile>,
    /// Bounded scheduling context, never part of the proof.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    peers: Vec<String>,
}

/// Share one temporary diagnostic index across workers with identical
/// inputs. Missing details cannot change the admission decision.
pub struct Evidence<'a> {
    dir: &'a Claimed,
    remaining: usize,
    files: BTreeMap<[u8; 32], Option<SealedFile>>,
}

impl<'a> Evidence<'a> {
    pub fn new(dir: &'a Claimed) -> Self {
        Self {
            dir,
            // One run can have many distinct proofs. Bound all attempts,
            // including an index whose write fails partway through.
            remaining: 32 << 20,
            files: BTreeMap::new(),
        }
    }

    pub fn attach(&mut self, seal: &mut Seal, paths: &Preparation) {
        let digest = paths.digest();
        seal.folders = Some(digest);
        if !seal.blocked() {
            let next = self.files.len();
            seal.details = self
                .files
                .entry(digest)
                .or_insert_with(|| {
                    let name = format!(".prepared-{next}.bin");
                    SealedFile::write(self.dir, &name, &paths.worker_details(&mut self.remaining)?)
                })
                .clone();
        }
    }
}

impl Drop for Evidence<'_> {
    fn drop(&mut self) {
        for file in self.files.values().flatten() {
            let _ = std::fs::remove_file(self.dir.path().join(&file.file));
        }
    }
}

impl Seal {
    /// Keep only a few recent peers, including ones that finished while
    /// the consumer awaited admission. An overlap cannot identify a writer.
    pub fn remember_peer(&mut self, target: &str) {
        if self.peers.len() == 3 {
            self.peers.remove(0);
        }
        self.peers.push(target.to_owned());
    }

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
                paths: before.inputs().shared_preparation().ok()?,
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

    pub(super) fn worker_revision(&self, target: &str) -> Option<&Revision> {
        self.revisions.as_ref()?.get(target)?.as_ref()
    }

    /// An edit after the coordinator's last check supersedes any retry
    /// note for this worker alone. A shared refusal already has its note.
    pub(crate) fn blocked_preparation(
        &mut self,
        target: &str,
        step: &str,
        seal: &Seal,
        dir: &Claimed,
    ) -> String {
        if seal.blocked()
            && let Some(change) = &seal.change
        {
            return change.message();
        }
        let row = self.worker_revision(target);
        let outcome = if row.is_some() && seal.folders.is_some() {
            PreparationOutcome::Blocked
        } else {
            PreparationOutcome::Unproven
        };
        let (paths, removed) = row
            .and_then(|row| {
                let bytes = seal.details.as_ref()?.read(dir, Preparation::MAX_DETAILS)?;
                Some(row.paths.worker_changes(&bytes))
            })
            .unwrap_or_default();
        let mut note = super::preparation_note::change(
            step,
            outcome,
            paths,
            removed,
            self.redactor(),
            Some((self.loaded, &self.place.repo)),
        );
        super::preparation_note::overlap(
            &mut note,
            seal.peers.iter().map(String::as_str),
            self.redactor(),
            "since preparation",
        );
        let message = note.at_handoff();
        self.preparation.insert(target.into(), note);
        message
    }

    pub(crate) fn confirms(&self, target: &str, seal: &Seal) -> bool {
        if seal.blocked() {
            return false;
        }
        let Some(expected) = seal.folders else {
            return false;
        };
        self.worker_revision(target)
            .is_some_and(|row| row.paths.digest() == expected)
    }
}
