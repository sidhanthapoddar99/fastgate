//! The tests of a target that run apart from the others, as its earlier runs showed. The record
//! only places a test and spares a second attempt. It never answers for one.

use crate::listing::Tests;
use fastgate_base::fs::upkeep::KEPT;
use fastgate_base::fs::{atomic, regular};
use fastgate_run::CaseId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAX_RECORD: usize = 16 << 20;

/// Why a test runs apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Why {
    /// It failed beside other tests and passed alone.
    Clashes,
    /// It failed alone too. Until it passes it runs alone, so a failure needs no second attempt.
    Fails,
    /// It failed beside the others in a call of its own too, as the test it clashes with may run
    /// there, and passed alone. It runs after the others, so it passes at its first attempt.
    Alone,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    why: Why,
    /// `Tests::definition` at that time.
    definition: String,
    since: SystemTime,
}

/// The record of one target, for every checkout of the project.
pub(crate) struct Clashes<'a> {
    path: PathBuf,
    tests: &'a Tests,
    /// The build folder and the checkout.
    places: [&'a Path; 3],
    entries: BTreeMap<String, Entry>,
}

impl<'a> Clashes<'a> {
    /// Reads the target's record in `folder`, without the tests that have to show it again: one
    /// that CTest does not list any more, one whose command or properties changed, because
    /// that is how a project keeps two tests apart, and one whose entry is a month old, because a
    /// change in the test's own code shows in neither. An unreadable record is an empty one.
    pub(crate) fn load(
        folder: &Path,
        target: &str,
        tests: &'a Tests,
        places: [&'a Path; 3],
    ) -> Self {
        let path = folder.join(format!("{target}.json"));
        let bytes = regular::read(&path, MAX_RECORD).ok().flatten();
        let entries = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let mut entries: BTreeMap<String, Entry> = entries.unwrap_or_default();
        entries.retain(|id, entry| {
            let now = tests.definition(&CaseId(id.clone()), places);
            let age = entry.since.elapsed().unwrap_or(Duration::ZERO);
            now.as_ref() == Some(&entry.definition) && age < KEPT
        });
        Self {
            path,
            tests,
            places,
            entries,
        }
    }

    pub(crate) fn has(&self, id: &CaseId) -> bool {
        self.entries.contains_key(&id.0)
    }

    /// Whether the test runs apart in a call of its own beside the others.
    pub(crate) fn joins(&self, id: &CaseId) -> bool {
        self.entries
            .get(&id.0)
            .is_some_and(|entry| entry.why == Why::Clashes)
    }

    pub(crate) fn add(&mut self, id: &CaseId, why: Why) {
        if let Some(definition) = self.tests.definition(id, self.places) {
            let entry = Entry {
                why,
                definition,
                since: SystemTime::now(),
            };
            self.entries.insert(id.0.clone(), entry);
        }
    }

    /// Notes that the test passed alone. One that failed alone before may run beside others again.
    pub(crate) fn passed(&mut self, id: &CaseId) {
        let stays = |known: &String, entry: &mut Entry| *known != id.0 || entry.why != Why::Fails;
        self.entries.retain(stays);
    }

    pub(crate) fn save(&self) -> Result<(), String> {
        let bytes = serde_json::to_vec(&self.entries).map_err(|why| why.to_string())?;
        atomic::write_unflushed(&self.path, &bytes).map_err(|fault| fault.cause)
    }
}

#[cfg(test)]
mod tests;
