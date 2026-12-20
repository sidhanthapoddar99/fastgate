//! A recipe may observe a transient file which even a content hash cannot show.
//! A worker always decides from the full digest. It opens a diagnostic
//! index only after a mismatch, to name current inputs in the refusal.
use super::{Run, SealedFile, Snapshot, around};
use fastgate_base::fs::claimed::Claimed;
use fastgate_cache::declared::{Preparation, Unindexed};
use fastgate_cache::ordinary::{PreparationChange, PreparationOutcome};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub struct Revision {
    pub snapshot: String,
    pub paths: std::sync::Arc<Preparation>,
}

/// Each consumer's revision, or why its look gave none.
pub type Revisions = BTreeMap<String, Result<Revision, String>>;

/// Why a consumer that no look reached has no revision.
pub const NO_LOOK: &str = "no look of its inputs finished";

/// Each consumer that lacks a revision on either side of the steps, in name order, with why on
/// each side that lacks one.
pub fn lacking<'a>(before: &'a Revisions, after: &'a Revisions) -> Vec<(&'a str, String)> {
    let mut found: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (rows, others, when) in [(before, after, "before"), (after, before, "after")] {
        let absent = others.keys().filter(|name| !rows.contains_key(*name));
        let failed = rows
            .iter()
            .filter_map(|(name, row)| Some((name, row.as_ref().err()?.as_str())));
        for (name, why) in failed.chain(absent.map(|name| (name, NO_LOOK))) {
            let sides = found.entry(name.as_str()).or_default();
            sides.push(format!("{when} the steps: {why}"));
        }
    }
    let joined = found
        .into_iter()
        .map(|(name, sides)| (name, sides.join("; ")));
    joined.collect()
}

/// Whether every consumer on either side has a revision after the steps. A look before the steps
/// that could not finish, because its `cwd` was not there yet or a tool the steps install was
/// missing, says only that the consumer was not ready before the steps: that never equals a
/// revision, so the steps count as changing its inputs, and the looks after them decide.
pub fn ready_after(before: &Revisions, after: &Revisions) -> bool {
    let named = before.keys().chain(after.keys());
    named
        .into_iter()
        .all(|name| after.get(name).is_some_and(Result::is_ok))
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Seal {
    pub folders: Option<[u8; 32]>,
    pub change: Option<PreparationChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    details: Option<SealedFile>,
    /// Why `details` is absent, when the coordinator tried to write it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unindexed: Option<Unindexed>,
    /// Bounded scheduling context, never part of the proof.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    peers: Vec<String>,
}

/// Share one temporary diagnostic index across workers with identical
/// inputs. Missing details cannot change the admission decision.
pub struct Evidence<'a> {
    dir: &'a Claimed,
    remaining: usize,
    files: BTreeMap<[u8; 32], Result<SealedFile, Unindexed>>,
}

/// What all of a run's indexes may take together.
const BUDGET: usize = 32 << 20;

impl<'a> Evidence<'a> {
    pub fn new(dir: &'a Claimed) -> Self {
        Self {
            dir,
            // One run can have many distinct proofs. Bound all attempts,
            // including an index whose write fails partway through.
            remaining: BUDGET,
            files: BTreeMap::new(),
        }
    }

    pub fn attach(&mut self, seal: &mut Seal, paths: &Preparation) {
        let digest = paths.digest();
        seal.folders = Some(digest);
        if !seal.blocked() {
            let next = self.files.len();
            let index = self.files.entry(digest).or_insert_with(|| {
                let name = format!(".prepared-{next}.bin");
                let bytes = paths.worker_details(&mut self.remaining)?;
                SealedFile::write(self.dir, &name, &bytes)
                    .map_err(|error| Unindexed::Unwritten { error })
            });
            (seal.details, seal.unindexed) = match index {
                Ok(file) => (Some(file.clone()), None),
                Err(why) => (None, Some(why.clone())),
            };
        }
    }
}

#[cfg(test)]
impl<'a> Evidence<'a> {
    /// Evidence whose indexes may take only `bytes` together.
    pub(crate) fn with_budget(dir: &'a Claimed, bytes: usize) -> Self {
        let mut evidence = Self::new(dir);
        evidence.remaining = bytes;
        evidence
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

    pub(super) fn observe_preparation(
        &mut self,
        target: &str,
        before: Result<&Snapshot, &fastgate_cache::Unkeyable>,
    ) {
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
        if before.is_err()
            && self
                .contracts
                .uncommitted(self.loaded, &self.place.repo, target)
        {
            return;
        }
        let row = before.map_err(|why| why.0.clone()).and_then(|before| {
            Ok(Revision {
                snapshot: before.digest().into(),
                paths: before.inputs().shared_preparation().map_err(|why| why.0)?,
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
        self.revisions.as_ref()?.get(target)?.as_ref().ok()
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
        let (paths, removed, unnamed) = match row {
            Some(row) => self.named_changes(&row.paths, seal, dir),
            None => (Vec::new(), 0, None),
        };
        let mut note = super::preparation_note::change(
            step,
            outcome,
            paths,
            removed,
            self.redactor(),
            Some((self.loaded, &self.place.repo)),
        );
        note.unnamed = unnamed;
        if outcome == PreparationOutcome::Unproven {
            let why = match self.revisions.as_ref().and_then(|rows| rows.get(target)) {
                Some(Err(why)) => why.as_str(),
                Some(Ok(_)) => "the run's look after the steps gave no revision",
                None => NO_LOOK,
            };
            let lacking = [(target, format!("before it started: {why}"))];
            super::preparation_note::unverified(&mut note, lacking, self.redactor());
        }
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

    /// The paths that differ from the coordinator's index, or why none can be named.
    fn named_changes(
        &self,
        current: &Preparation,
        seal: &Seal,
        dir: &Claimed,
    ) -> (Vec<std::path::PathBuf>, usize, Option<String>) {
        let none = |why: String| (Vec::new(), 0, Some(why));
        if seal.folders == Some(current.digest()) {
            return none(
                "every file and folder of its proof matches the coordinator's, so what changed is \
                 in its key beside them, such as installed packages, tools or its environment"
                    .into(),
            );
        }
        let bytes = match (&seal.details, &seal.unindexed) {
            (Some(file), _) => file.read_checked(dir, Preparation::MAX_DETAILS),
            (None, Some(why)) => return none(self.unindexed(why, current)),
            (None, None) => Err("the coordinator sent none"),
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(why) => {
                return none(format!(
                    "the coordinator's index of the proof cannot be used: {why}"
                ));
            }
        };
        let (paths, removed) = current.worker_changes(&bytes);
        if paths.is_empty() && removed == 0 {
            return none(
                "every row matches the coordinator's index, though the two proofs differ".into(),
            );
        }
        (paths, removed, None)
    }

    fn unindexed(&self, why: &Unindexed, current: &Preparation) -> String {
        const ROWS: usize = Preparation::MAX_DETAILS / Preparation::ROW;
        match why {
            Unindexed::Large { rows } => format!(
                "its proof has {rows} rows, more than the {ROWS} one index holds, so no index was written{}",
                self.largest(current)
            ),
            Unindexed::Spent { rows, left } => format!(
                "its proof has {rows} rows, and earlier proofs of this run left {left} of the {BUDGET} bytes all indexes share"
            ),
            Unindexed::Unwritten { error } => format!(
                "the coordinator could not write its index: {}",
                self.redactor().apply(error)
            ),
        }
    }

    /// The folders that hold the largest shares of the consumer's own rows, which are what the
    /// coordinator could not index, give or take what changed. "Most" only for over half.
    fn largest(&self, current: &Preparation) -> String {
        let total = current.rows().max(1);
        let shown: Vec<_> = current
            .largest_folders(3)
            .into_iter()
            .map(|(folder, n)| {
                let name = self.redactor().visible_ignored(&folder);
                let name = name.map_or_else(|| "a protected folder".into(), |f| format!("`{f}`"));
                (name, n * 100 / total, n * 2 > total)
            })
            .collect();
        let Some((first, share, most)) = shown.first() else {
            return String::new();
        };
        let rest = shown[1..]
            .iter()
            .map(|(name, share, _)| format!("{name} ({share}%)"));
        let rest: Vec<_> = rest.collect();
        match (most, rest.is_empty()) {
            (true, true) => format!("; most rows are in {first} ({share}%)"),
            (true, false) => format!(
                "; most rows are in {first} ({share}%), then {}",
                rest.join(", ")
            ),
            (false, _) => {
                let all: Vec<_> = std::iter::once(format!("{first} ({share}%)"))
                    .chain(rest)
                    .collect();
                format!("; the largest folders are {}", all.join(", "))
            }
        }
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
