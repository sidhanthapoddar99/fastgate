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
use fastgate_exec::process::owned;
use fastgate_lang_rust::builds::notes::SlotNote;
use fastgate_store::{Area, Home, ProjectId};
use fastgate_workspace::config::{Loaded, RunKind};
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub(in crate::commands) mod borrowed;
pub(crate) mod failed;

const FOLDER: &str = "open-ends";
/// The most bytes of a note, which holds the names of what runs.
const LONGEST: usize = 1 << 20;

/// The worker can die along with its in-memory table. Leave one receipt per group in the
/// lease's log folder, where the supervisor can still read it after the worker is gone.
pub(crate) fn extra(home: &Home, project: &ProjectId, lease: &fastgate_base::RunId, group: &str) {
    use sha2::{Digest, Sha256};
    let Ok((logs, _)) = home.project_dir(Area::Logs, project) else {
        return;
    };
    let dir = logs.join(lease.as_str());
    let folder = Folder::open_private(&dir)
        .or_else(|_| Folder::claim(&dir))
        .or_else(|_| Folder::open_private(&dir));
    if let Ok(folder) = folder {
        let key = fastgate_base::hex::encode(Sha256::digest(group));
        let _ = folder.write_once(&format!(".extra-{key}"), group.as_bytes());
    }
}

/// What a verified memory stop leaves for the next command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::commands) enum Extras {
    None,
    Saved,
    Unsaved,
}

/// Only a stop at this lease's own limit can turn receipts into scheduling hints.
pub(in crate::commands) fn stopped_extras(
    (home, project, loaded): (&Home, &ProjectId, &Loaded),
    lease: &fastgate_base::RunId,
) -> Extras {
    let Ok((logs, _)) = home.project_dir(Area::Logs, project) else {
        return Extras::None;
    };
    let Ok(folder) = Folder::open_private(&logs.join(lease.as_str())) else {
        return Extras::None;
    };
    let receipts = names(&folder, ".extra-");
    let mut groups = receipts
        .iter()
        .filter_map(|name| {
            let bytes = folder.read_bounded(name, LONGEST).ok()??;
            let group = String::from_utf8(bytes).ok()?;
            let known = loaded.config.model.targets.contains_key(&group);
            known.then_some(group)
        })
        .peekable();
    if groups.peek().is_none() {
        return Extras::None;
    }
    let Ok((dir, _)) = home.cache_dir(fastgate_store::CacheShare::Builds, project) else {
        return Extras::Unsaved;
    };
    let now = fastgate_base::time::now_ms();
    let mut result = Extras::Saved;
    for group in groups {
        if SlotNote::new(&dir, loaded, &group).save(now).is_err() {
            result = Extras::Unsaved;
        }
    }
    result
}

/// A green run of `targets` keeps the hints of its groups for longer, when extra tests would still
/// not fit. `fits` says whether they would. Only a hint that is a day old asks it.
pub(in crate::commands) fn renew_extras(
    (home, project, loaded): (&Home, &ProjectId, &Loaded),
    targets: &[String],
    fits: impl FnOnce() -> bool,
) {
    let runs = &loaded.config.runs;
    let is_rust = |name: &&String| {
        let run = runs.get(name.as_str());
        run.is_some_and(|run| matches!(run.kind, RunKind::Rust(_)))
    };
    let mut groups = targets.iter().filter(is_rust).peekable();
    if groups.peek().is_none() {
        return;
    }
    let Ok((dir, _)) = home.cache_dir(fastgate_store::CacheShare::Builds, project) else {
        return;
    };
    let now = fastgate_base::time::now_ms();
    let old: Vec<_> = groups
        .map(|group| SlotNote::new(&dir, loaded, group))
        .filter(|note| note.renewable(now))
        .collect();
    if old.is_empty() || fits() {
        return;
    }
    for note in old {
        // A hint that could not be saved ends on its day.
        let _ = note.save(now);
    }
}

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
        let notes = self.name("");
        // Without the watcher the stop is a kill, whose notes the holder of the lease settles.
        let _ = owned::install();
        owned::at_stop(move || end((&home, &project), &notes, true));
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
    end(place, &format!("{lease}."), stopped);
}

fn end((home, project): (&Home, &ProjectId), notes: &str, stopped: bool) {
    let left = left((home, project), notes, stopped);
    if withdraw_everywhere(home, project, &left.leaves) {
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
