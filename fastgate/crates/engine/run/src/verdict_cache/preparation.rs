//! A recipe may observe a transient file which even a content hash cannot show.
//! A worker always decides from the full digest. It opens a diagnostic
//! index only after a mismatch, to name current inputs in the refusal.
use super::snapshot::handoff;
use super::unsettled::Unrested;
use super::{Handed, Run, SealedFile, Snapshot, Told, around};
use fastgate_cache::declared::{Preparation, Unindexed};
use fastgate_cache::ordinary::{PreparationChange, PreparationOutcome};
use std::collections::BTreeMap;
use std::io;
use tempfile::NamedTempFile;

#[derive(Debug)]
pub struct Revision {
    pub snapshot: String,
    pub paths: std::sync::Arc<Preparation>,
    /// What the snapshot stands for, while the steps may still run again.
    pub look: Option<super::unsettled::Look>,
    /// The same inputs without the ignored files that no step names.
    pub beside: Option<super::built_beside::Beside>,
}

impl PartialEq for Revision {
    fn eq(&self, other: &Self) -> bool {
        self.snapshot == other.snapshot && self.paths == other.paths
    }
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
            sides.push(format!("{when} the recipes: {why}"));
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
    /// Why the target stores no pass, though it may start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsettled: Option<String>,
    /// The rest of the message when `unsettled` names a question that a tool did not answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unanswered: Option<Told>,
    /// What must still be so of a consumer whose inputs moved, for it to start all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside: Option<super::built_beside::Beside>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) details: Option<SealedFile>,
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
    /// Makes a file that this process hands its workers.
    hand_over: &'a dyn Fn() -> io::Result<NamedTempFile>,
    remaining: usize,
    files: BTreeMap<[u8; 32], Result<Handed, Unindexed>>,
}

/// What all of a run's indexes may take together.
const BUDGET: usize = 32 << 20;

impl<'a> Evidence<'a> {
    pub fn new(hand_over: &'a dyn Fn() -> io::Result<NamedTempFile>) -> Self {
        Self {
            hand_over,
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
            let index = self.files.entry(digest).or_insert_with(|| {
                let bytes = paths.worker_details(&mut self.remaining)?;
                let file = (self.hand_over)().and_then(|file| Handed::write(file, &bytes));
                file.map_err(|why| Unindexed::Unwritten {
                    error: why.to_string(),
                })
            });
            (seal.details, seal.unindexed) = match index {
                Ok(file) => (Some(file.seal.clone()), None),
                Err(why) => (None, Some(why.clone())),
            };
        }
    }
}

#[cfg(test)]
impl<'a> Evidence<'a> {
    /// Evidence whose indexes may take only `bytes` together.
    pub(crate) fn with_budget(
        hand_over: &'a dyn Fn() -> io::Result<NamedTempFile>,
        bytes: usize,
    ) -> Self {
        let mut evidence = Self::new(hand_over);
        evidence.remaining = bytes;
        evidence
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

    /// Puts back each row of the `first` look that the look just taken cannot stand in for: it gave
    /// no revision, or an input moved between the two. A new build folder moves neither.
    pub(super) fn keep_moved(&mut self, first: Revisions) {
        let Some(rows) = self.revisions.as_mut() else {
            return;
        };
        for (target, was) in first {
            let same = match (&was, rows.get(&target)) {
                (Ok(was), Some(Ok(now))) => handoff(&was.snapshot) == handoff(&now.snapshot),
                (was, now) => was.is_err() && now.is_some(),
            };
            if !same {
                rows.insert(target, was);
            }
        }
    }

    /// Merges this look's rows into `baseline`, whose seeded row for a consumer the look found
    /// keyless goes, because such a consumer owes the steps no proof.
    pub fn add_preparation(&mut self, baseline: &mut Revisions) {
        baseline.extend(self.take_preparation());
        baseline.retain(|name, _| !self.keyless.contains_key(name));
    }

    /// Register expected leaves before taking the listing. A failed
    /// listing never reaches the per-target snapshot callbacks. A target
    /// that has no key stores nothing, so the steps owe it no proof.
    pub fn requires_preparation(&self, target: &str) -> bool {
        self.permits(target) && !self.keyless.contains_key(target)
    }

    pub(super) fn observe_preparation(
        &mut self,
        target: &str,
        before: Result<&Snapshot, &fastgate_cache::Unkeyable>,
    ) {
        // No key by nature is no evidence of a changed input, and neither is a tool that did not
        // answer: such a consumer runs and stores nothing, and records no row, so it stops no
        // neighbour.
        if let Err(why) = before {
            let unanswered = self.answers.said_instead(&why.0);
            if why.is_keyless() || unanswered.is_some() {
                let why = Unrested {
                    unanswered,
                    ..why.0.as_str().into()
                };
                self.keyless.insert(target.to_owned(), why);
                return;
            }
        }
        self.keyless.remove(target);
        let Some(rows) = self.revisions.as_mut() else {
            return;
        };
        let config = &self.loaded.config;
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        if around::steps(config, above, &config.runs[target]).is_empty() {
            return;
        }
        let row = before.map_err(|why| why.0.clone()).and_then(|before| {
            Ok(Revision {
                snapshot: before.key().into(),
                paths: before.inputs().shared_preparation().map_err(|why| why.0)?,
                look: Some(before.look()),
                beside: None,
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
    pub(crate) fn blocked_preparation(&mut self, target: &str, step: &str, seal: &Seal) -> String {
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
        let Named {
            paths,
            removed,
            unnamed,
            new_folders,
        } = match row {
            Some(row) => self.named_changes(target, row, seal),
            None => Named::none(None),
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
                Some(Ok(_)) => "the run's look after the recipes gave no revision",
                None => NO_LOOK,
            };
            let lacking = [(target, format!("before it started: {why}"))];
            super::preparation_note::unverified(&mut note, lacking, self.redactor());
        }
        let peers = seal.peers.iter().map(String::as_str);
        match new_folders
            .iter()
            .find_map(|folder| self.ignored_folder(folder))
        {
            Some((folder, hint)) => super::preparation_note::new_ignored_folder(
                &mut note,
                (&folder, &hint),
                peers,
                self.redactor(),
            ),
            None => super::preparation_note::overlap(
                &mut note,
                peers,
                self.redactor(),
                "since preparation",
            ),
        }
        let message = note.at_handoff();
        self.preparation.insert(target.into(), note);
        message
    }

    /// A folder that appeared after the coordinator's look, as shown, with the `.fastignore` advice
    /// for it, when Git ignores it and masking hides neither. Such a folder is most often a build
    /// or cache folder that a target of the run made, which the project counts by mistake.
    fn ignored_folder(&self, folder: &std::path::Path) -> Option<(String, String)> {
        let shown = self.redactor().visible_ignored(folder)?;
        let relative = fastgate_base::path::slashes(folder)?;
        if !self.place.repo.ignores(&relative).ok()? {
            return None;
        }
        let hint = self.place.exclude.hint(folder)?;
        (!self.redactor().protects(&hint)).then_some((shown, hint))
    }

    /// The paths that differ from the coordinator's index, or why none can be named.
    fn named_changes(&self, target: &str, row: &Revision, seal: &Seal) -> Named {
        let current = &row.paths;
        let none = |why: String| Named::none(Some(why));
        if seal.folders == Some(current.digest()) {
            return none(
                "every file and folder of its proof matches the coordinator's, so what changed is \
                 in its key beside them, such as installed packages, tools or its environment"
                    .into(),
            );
        }
        let bytes = match (&seal.details, &seal.unindexed) {
            (Some(file), _) => file.read_checked(Preparation::MAX_DETAILS),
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
        let (mut paths, removed) = current.worker_changes(&bytes);
        if paths.is_empty() && removed == 0 {
            return none(
                "every row matches the coordinator's index, though the two proofs differ".into(),
            );
        }
        // What stops no consumer is no cause, unless nothing else is known.
        if let Some(unread) = self.unread_since(target, row, seal)
            && !paths.iter().all(|path| unread(path))
        {
            paths.retain(|path| !unread(path));
        }
        let new_folders = (current.new_folders(&bytes, &paths).into_iter())
            .map(std::path::Path::to_path_buf)
            .collect();
        Named {
            paths,
            removed,
            unnamed: None,
            new_folders,
        }
    }

    fn unindexed(&self, why: &Unindexed, current: &Preparation) -> String {
        const ROWS: usize = Preparation::MAX_DETAILS / Preparation::ROW;
        match why {
            Unindexed::Large { rows } => format!(
                "the coordinator's proof has {rows} rows, more than the {ROWS} one index holds, so it wrote no index{}",
                self.largest(current)
            ),
            Unindexed::Spent { rows, left } => format!(
                "the coordinator's proof has {rows} rows, and earlier proofs of this run left {left} of the {BUDGET} bytes all indexes share"
            ),
            Unindexed::Unwritten { error } => format!(
                "the coordinator could not write its index: {}",
                self.redactor().apply(error)
            ),
        }
    }

    /// The folders that hold the largest shares of the consumer's own rows, which differ from the
    /// coordinator's only by what changed. "Most" only for a folder with over half of them.
    fn largest(&self, current: &Preparation) -> String {
        let total = current.rows().max(1);
        let shown: Vec<_> = current
            .largest_folders(3)
            .into_iter()
            .map(|(folder, n)| {
                let name = self.redactor().visible_ignored(&folder);
                let name = name.map_or_else(|| "a protected folder".into(), |f| format!("`{f}`"));
                (format!("{name} ({}%)", n * 100 / total), n * 2 > total)
            })
            .collect();
        let Some(((first, most), rest)) = shown.split_first() else {
            return String::new();
        };
        let rest: Vec<_> = rest.iter().map(|(folder, _)| folder.as_str()).collect();
        let own = format!("; of this consumer's own {total} rows");
        match (most, rest.is_empty()) {
            (true, true) => format!("{own}, most are in {first}"),
            (true, false) => format!("{own}, most are in {first}, then {}", rest.join(", ")),
            (false, _) => {
                let all = [vec![first.as_str()], rest].concat();
                format!("{own}, the largest folders are {}", all.join(", "))
            }
        }
    }

    /// In a worker: whether `target` starts and stores no pass, because the look right after its
    /// steps gave it no key, so nothing says that this one finds the same.
    pub(super) fn keyless_before(&mut self, target: &str, seal: &Seal) -> bool {
        let none = !seal.blocked() && seal.folders.is_none();
        let Some(why) = seal.unsettled.as_ref().filter(|_| none) else {
            return false;
        };
        if let Some(rest) = &seal.unanswered {
            self.tell_unanswered(target, (why, rest), None);
        }
        self.forget(target);
        self.settled.remove(target);
        self.refuse(target, why);
        true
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

/// What a worker can name of its changed proof: the current paths, how many were removed, why none
/// is named, and the folders among the paths that appeared after the coordinator's look.
struct Named {
    paths: Vec<std::path::PathBuf>,
    removed: usize,
    unnamed: Option<String>,
    new_folders: Vec<std::path::PathBuf>,
}

impl Named {
    fn none(unnamed: Option<String>) -> Self {
        Self {
            paths: Vec::new(),
            removed: 0,
            unnamed,
            new_folders: Vec::new(),
        }
    }
}
