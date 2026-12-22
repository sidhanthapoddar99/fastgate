//! How far the targets came whose passes their run did not look for.
//!
//! Such a run ends an older pass only once a target ended red, as [`Mark`] says, and the worker that
//! ran the target does it. A worker that is gone by then cannot. So a note lies in the project's log
//! folder while such a target or check runs, and whatever outlives the worker ends the passes that a
//! note is left of. The log folder's own upkeep removes a note that nobody is left to read.
//!
//! [`Mark`]: fastgate_run::verdict_cache::Mark

use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_cache::ordinary::Results;
use fastgate_store::{Area, Home, ProjectId};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const FOLDER: &str = "open-ends";
/// The most bytes of a note, which holds the names of what runs.
const LONGEST: usize = 1 << 20;

/// The notes of the command `run`, whose every process works under the lease `lease`. A gate runs
/// several such commands under one lease, and so can a target that calls fastgate.
pub(super) struct OpenEnds<'a> {
    pub(super) home: &'a Home,
    pub(super) project: &'a ProjectId,
    pub(super) lease: &'a str,
    pub(super) run: &'a str,
}

impl OpenEnds<'_> {
    fn name(&self, what: &str) -> String {
        format!("{}.{}.{what}", self.lease, self.run)
    }

    /// Says what runs together as `what`, and whether a case of each failed.
    pub(super) fn note(&self, what: &str, leaves: &BTreeMap<&str, bool>) {
        // Without the note a lost worker goes unnoticed, as in a store that cannot be written.
        let Ok(bytes) = serde_json::to_vec(leaves) else {
            return;
        };
        let Some(path) = path(self.home, self.project) else {
            return;
        };
        // Another run can make the folder at the same time.
        let folder = Folder::open_private(&path)
            .or_else(|_| Folder::claim(&path))
            .or_else(|_| Folder::open_private(&path));
        if let Ok(folder) = folder {
            let _ = folder.replace(&self.name(what), &bytes);
        }
    }

    /// The end of `what` is settled.
    pub(super) fn close(&self, what: &str) {
        if let Some(folder) = open(self.home, self.project) {
            let _ = folder.remove(&self.name(what));
        }
    }

    /// The run itself stopped `what`, which says nothing against it unless a case had failed.
    pub(super) fn stopped(&self, what: &str) {
        let folder = open(self.home, self.project);
        let note = folder.and_then(|folder| read(&folder, &self.name(what)));
        if !note.is_some_and(|leaves| leaves.into_values().any(|failed| failed)) {
            self.close(what);
        }
    }

    /// Takes the notes that are left, and gives what ran without an end that stands. A user who
    /// `stopped` the command says nothing against what had no failed case.
    pub(super) fn take(&self, stopped: bool) -> BTreeSet<String> {
        take((self.home, self.project), &self.name(""), stopped)
    }
}

/// Ends every pass of what still ran under the lease `lease`, for a command that lost its worker.
/// It knows neither the files nor the environment that each began with.
pub(super) fn end_lost((home, project): (&Home, &ProjectId), lease: &str, stopped: bool) {
    let lost = take((home, project), &format!("{lease}."), stopped);
    if lost.is_empty() {
        return;
    }
    if let Ok(store) = Results::open_verdict(home, project) {
        for leaf in lost {
            // A store that cannot be written keeps its passes, as after any other failure.
            let _ = store.end_verdicts(&leaf, lease);
        }
    }
}

fn path(home: &Home, project: &ProjectId) -> Option<PathBuf> {
    let (logs, _) = home.project_dir(Area::Logs, project).ok()?;
    Some(logs.join(FOLDER))
}

fn open(home: &Home, project: &ProjectId) -> Option<Folder> {
    Folder::open_private(&path(home, project)?).ok()
}

fn read(folder: &Folder, name: &str) -> Option<BTreeMap<String, bool>> {
    serde_json::from_slice(&folder.read_bounded(name, LONGEST).ok()??).ok()
}

fn take((home, project): (&Home, &ProjectId), prefix: &str, stopped: bool) -> BTreeSet<String> {
    let Some(folder) = open(home, project) else {
        return BTreeSet::new();
    };
    let entries = std::fs::read_dir(folder.path()).into_iter().flatten();
    let names = entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    let mut left = BTreeSet::new();
    for name in names.filter(|name| name.starts_with(prefix)) {
        let leaves = read(&folder, &name).into_iter().flatten();
        let lost = leaves.filter(|(_, failed)| *failed || !stopped);
        left.extend(lost.map(|(leaf, _)| leaf));
        let _ = folder.remove(&name);
    }
    left
}
