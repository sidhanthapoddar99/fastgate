//! How far the targets came whose passes their run did not look for.
//!
//! Such a run ends an older pass only once a target ended red, as [`Mark`] says, and the worker that
//! ran the target does it. A worker that is gone by then cannot. So a note lies in the project's log
//! folder while such a target or check runs, and whatever outlives the worker ends the passes that a
//! note is left of. The log folder's own upkeep removes a note that nobody is left to read.
//!
//! [`Mark`]: fastgate_run::verdict_cache::Mark

use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_cache::graph::withdraw_everywhere;
use fastgate_cache::ordinary::{Outlives, Results};
use fastgate_exec::process::owned;
use fastgate_store::{Area, Home, ProjectId};
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub(crate) mod failed;

const FOLDER: &str = "open-ends";
/// The most bytes of a note, which holds the names of what runs.
const LONGEST: usize = 1 << 20;

/// What a note says of each leaf that still ran: whether a case of it had failed.
type Ran = BTreeMap<String, bool>;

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
        keep((self.home, self.project), &self.name(what), &bytes);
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
        let note = folder.and_then(|folder| read::<Ran>(&folder, &self.name(what)));
        if !note.is_some_and(|leaves| leaves.into_values().any(|failed| failed)) {
            self.close(what);
        }
    }

    /// What the notes that are left say. A user who `stopped` the command says nothing against what
    /// had no failed case.
    pub(super) fn left(&self, stopped: bool) -> Left {
        left((self.home, self.project), &self.name(""), stopped)
    }

    /// Ends the passes of what the command's notes left once a signal stops this process, for a
    /// command under the lease of another one. No process of its own outlives the stop, and a script
    /// that holds the lease can start the next command.
    pub(super) fn end_at_stop(&self) {
        let (home, project) = (self.home.clone(), self.project.clone());
        let (notes, lease) = (self.name(""), self.lease.to_owned());
        // Without the watcher the stop is a kill, whose notes the holder of the lease settles.
        let _ = owned::install();
        owned::at_stop(move || end((&home, &project), (&notes, &lease), true));
    }
}

/// What ran without an end that stands. The notes stay until [`Left::settled`], so whoever ends the
/// passes can fail or die too, and leave them to what outlives it.
#[derive(Default)]
pub(super) struct Left {
    pub(super) leaves: BTreeSet<String>,
    notes: Option<(Folder, Vec<String>)>,
}

impl Left {
    /// The passes of the leaves are ended.
    pub(super) fn settled(self) {
        if let Some((folder, names)) = self.notes {
            for name in names {
                let _ = folder.remove(&name);
            }
        }
    }
}

/// Ends every pass of what still ran under the lease `lease`, for a command that lost its worker.
/// It knows neither the files nor the environment that each began with.
pub(super) fn end_lost(place: (&Home, &ProjectId), lease: &str, stopped: bool) {
    end(place, (&format!("{lease}."), lease), stopped);
}

fn end((home, project): (&Home, &ProjectId), (notes, lease): (&str, &str), stopped: bool) {
    let left = left((home, project), notes, stopped);
    let mut ended = true;
    if !left.leaves.is_empty() {
        let store = Results::open_verdict(home, project);
        for leaf in &left.leaves {
            // One that the disk did not confirm is ended all the same.
            let end = |store: &Results| store.end_all(leaf, lease) != Err(Outlives::NothingWorked);
            ended &= store.as_ref().is_ok_and(end);
        }
        // With the marks alone no result from before answers, also none in a graph.
        withdraw_everywhere(home, project, &left.leaves);
    }
    if ended {
        left.settled();
    }
}

fn path(home: &Home, project: &ProjectId) -> Option<PathBuf> {
    let (logs, _) = home.project_dir(Area::Logs, project).ok()?;
    Some(logs.join(FOLDER))
}

fn open(home: &Home, project: &ProjectId) -> Option<Folder> {
    Folder::open_private(&path(home, project)?).ok()
}

/// Writes the note `name`, when the project's logs have a place.
fn keep((home, project): (&Home, &ProjectId), name: &str, bytes: &[u8]) {
    let Some(path) = path(home, project) else {
        return;
    };
    // Another run can make the folder at the same time.
    let folder = Folder::open_private(&path)
        .or_else(|_| Folder::claim(&path))
        .or_else(|_| Folder::open_private(&path));
    if let Ok(folder) = folder {
        let _ = folder.replace(name, bytes);
    }
}

fn read<T: DeserializeOwned>(folder: &Folder, name: &str) -> Option<T> {
    serde_json::from_slice(&folder.read_bounded(name, LONGEST).ok()??).ok()
}

/// The names of the notes in `folder` that begin with `prefix`.
fn names(folder: &Folder, prefix: &str) -> Vec<String> {
    let entries = std::fs::read_dir(folder.path()).into_iter().flatten();
    let names = entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    names.filter(|name| name.starts_with(prefix)).collect()
}

fn left((home, project): (&Home, &ProjectId), prefix: &str, stopped: bool) -> Left {
    let Some(folder) = open(home, project) else {
        return Left::default();
    };
    let names = names(&folder, prefix);
    let ran = names
        .iter()
        .filter_map(|name| read::<Ran>(&folder, name))
        .flatten();
    let lost = ran.filter(|(_, failed)| *failed || !stopped);
    Left {
        leaves: lost.map(|(leaf, _)| leaf).collect(),
        notes: Some((folder, names)),
    }
}

#[cfg(test)]
mod tests;
