//! What the last pass of each target in a checkout counts that Git does not list, so a selection by
//! Git's changes still finds an edit to it. It holds every such file in the checkout, as the key
//! counts it. A new compiler or another variable is no file there: a run with no change set sees
//! those by the key.
//!
//! Each target has a file of its own, written before every pass that is stored, and for one that is
//! reused when the file does not speak for it yet. It speaks for the pass that it names, while the
//! target's note in this checkout names the same one: an older version of fastgate and a run that
//! was stopped halfway leave two names. Then, and when a file is lost or cannot be read, nobody
//! knows what the pass counts. So a selection looks the target up, and the pass found by its key
//! gives it a whole record again.

use super::ignored::Baseline;
use super::{Retained, VerdictNote};
use crate::files::ignored::Counted;
use crate::ordinary::{MAX_ENTRY, Results, Stored, VerdictKey, checkout_id, facts, read};
use fastgate_base::fs::flock;
use fastgate_base::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

/// What the name of a record starts with, and that of the lock of a checkout's records.
const RECORD: &str = "counted-";

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// The pass, or `None` when nobody knows what it counts.
    pass: Option<Baseline>,
    /// `None` too when the list of its files is too long to keep.
    pub counted: Option<Counted>,
    /// The files that a test opened and the key leaves out. A later fresh run looks at each before
    /// and after, as at an input.
    pub opened: BTreeSet<String>,
    /// Whether a look found a file otherwise since, or the list could not be made. The next pass
    /// makes the record new then, also the same pass, because the key may count that file as
    /// before.
    stale: bool,
    /// Recipe outputs of a verified whole pass in this checkout, bound to its declaration.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    recipes: BTreeMap<String, String>,
}

impl Record {
    pub fn new(pass: Option<Baseline>, counted: Option<Counted>, opened: BTreeSet<String>) -> Self {
        Self {
            pass,
            stale: counted.is_none(),
            counted,
            opened,
            recipes: BTreeMap::new(),
        }
    }

    /// A partial pass can carry forward the same evidence, never establish new outputs.
    pub fn with_recipes(mut self, key: &VerdictKey, scoped: bool, known: Option<&Self>) -> Self {
        let facts = recipe_facts(key);
        if !scoped || known.is_some_and(|record| !record.stale && record.recipes == facts) {
            self.recipes = facts;
        }
        self
    }

    pub fn same_recipes(&self, key: &VerdictKey) -> bool {
        !self.stale && !self.recipes.is_empty() && self.recipes == recipe_facts(key)
    }

    /// Whether it says all there is to say of `pass`.
    pub fn speaks_for(&self, pass: Option<&Baseline>) -> bool {
        pass.is_some() && self.pass.as_ref() == pass && !self.stale
    }
}

fn recipe_facts(key: &VerdictKey) -> BTreeMap<String, String> {
    let mut facts: BTreeMap<_, _> = key
        .facts
        .iter()
        .filter(|(name, _)| facts::recipe_name(name).is_some())
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if !facts.is_empty() {
        for part in ["settings", "action"] {
            if let Some(value) = key.parts.get(part) {
                facts.insert(part.into(), value.clone());
            }
        }
    }
    facts
}

impl Results {
    /// The record of `target`, or `None` when the target never passed here. One that nobody can
    /// trust holds no list.
    pub fn counted(&self, root: &Path, target: &str) -> Option<Record> {
        let record = self.trusted(root, target)?;
        // A run that stores a pass right now has both names right when its turn ends.
        let turn = record.pass.is_none().then(|| self.turn(root));
        match turn {
            Some(Ok(_turn)) => self.trusted(root, target),
            _ => Some(record),
        }
    }

    fn trusted(&self, root: &Path, target: &str) -> Option<Record> {
        let named = self.named(root, target);
        match read::<Record>(&self.counted_path(root, target)) {
            Stored::Nothing if named.is_none() => None,
            Stored::Kept(record) if record.pass.is_some() && record.pass == named => Some(record),
            Stored::Kept(Record { opened, .. }) => Some(Record::new(None, None, opened)),
            Stored::Nothing | Stored::Unreadable => Some(Record::default()),
        }
    }

    /// Makes `record` the one of `target`, has `publish` store its pass, and once that is done,
    /// names the pass in the target's note. A record that cannot be written stores none.
    pub fn keep_counted<T>(
        &self,
        (root, target): (&Path, &str),
        record: &Record,
        publish: impl FnOnce() -> Option<T>,
    ) -> io::Result<Option<T>> {
        let _turn = self.turn(root)?;
        write(&self.counted_path(root, target), record)?;
        let published = publish();
        let path = self.note_path(root, target);
        if published.is_some() {
            // The first run in a checkout writes its notes at its end.
            let mut note = read::<Retained>(&path).hint().unwrap_or_else(|| Retained {
                note: VerdictNote {
                    why: "a verified pass was stored".into(),
                    ..VerdictNote::default()
                },
                ..Retained::default()
            });
            note.ignored_pass.clone_from(&record.pass);
            // Where this fails, nobody trusts the record, and the next pass makes it new.
            let _ = super::write_ordinary(&path, &serde_json::to_vec(&note)?);
        }
        Ok(published)
    }

    /// Keeps what a look at `was`, the record of `target`, found out: that a file `moved`, or the
    /// `fresh` revisions of files that hold what they held. A record that a run wrote since stays.
    pub fn refresh_counted(
        &self,
        (root, target): (&Path, &str),
        was: &Record,
        (moved, fresh): (bool, Option<Counted>),
    ) {
        if fresh.is_none() && was.stale >= moved {
            return;
        }
        let Ok(_turn) = self.turn(root) else { return };
        let now = self.trusted(root, target);
        if let Some(now) = now.filter(|now| now.pass == was.pass) {
            let record = Record {
                counted: fresh.or(now.counted),
                stale: now.stale || moved,
                ..now
            };
            // The old record is still true: it only has the next look read the same files again.
            let _ = write(&self.counted_path(root, target), &record);
        }
    }

    /// The pass that the note of `target` names. Only [`Self::keep_counted`] names another one.
    pub(super) fn named(&self, root: &Path, target: &str) -> Option<Baseline> {
        let note = read::<Retained>(&self.note_path(root, target)).hint()?;
        note.ignored_pass
    }

    /// Held while a record or the name of a pass changes.
    pub(super) fn turn(&self, root: &Path) -> io::Result<flock::FileLock> {
        let name = format!("{RECORD}{}.lock", checkout(root));
        flock::FileLock::exclusive(flock::open_lock_file(&self.folder.join(name))?)
    }

    fn counted_path(&self, root: &Path, target: &str) -> PathBuf {
        let target = hex::encode(Sha256::digest(target.as_bytes()));
        self.folder
            .join(format!("{RECORD}{}-{target}.json", checkout(root)))
    }
}

pub(super) fn checkout(root: &Path) -> String {
    let real = fastgate_base::path::canonical(root);
    checkout_id(real.as_deref().unwrap_or(root))
}

fn write(path: &Path, record: &Record) -> io::Result<()> {
    let bytes = |record: &Record| serde_json::to_vec(record).map_err(io::Error::other);
    let mut text = bytes(record)?;
    if text.len() > MAX_ENTRY {
        text = bytes(&Record {
            pass: record.pass.clone(),
            ..Record::default()
        })?;
    }
    super::write_ordinary(path, &text)
}

#[cfg(test)]
mod tests;
