//! Every project's suggestions for a reader that changes nothing, such as the live view.

use super::cache::{self, Saved};
use super::look::{LOCKED, Newest};
use super::track::{self, Tracked};
use super::{Configured, Snapshot};
use crate::timings::open_reader_within;
use crate::{Reader, commands};
use fastgate_diag::Diagnostic;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One project's suggestions as its newest run or gate leaves them.
#[derive(Clone, Debug)]
pub struct Current {
    pub project: String,
    pub snapshot: Snapshot,
    /// The history of its suggestions, with this look.
    pub tracked: Vec<Tracked>,
    /// The folder where its newest command ran, when the store keeps one.
    pub worktree: Option<PathBuf>,
}

/// What the project's config says of its targets, from the folder where its newest command ran.
/// `None` when that cannot be read.
pub type ReadConfig<'a> = &'a dyn Fn(&Path) -> Option<Configured>;

/// Looks for suggestions and keeps what it found, so asking again costs little until a project
/// runs again. It writes nothing, and `fastgate improve` or a run keeps the same findings later.
#[derive(Default)]
pub struct View {
    /// By project: its newest command, and what the history said after that.
    looked: BTreeMap<String, (String, Snapshot)>,
}

impl View {
    /// The suggestions of `only` or of every project, the one that ran last first.
    pub fn read(
        &mut self,
        home: &Path,
        only: Option<&str>,
        config: ReadConfig<'_>,
    ) -> Result<Vec<Current>, String> {
        let saved = cache::load_all(home)
            .map_err(|why| format!("the project insights could not be read: {why}"))?;
        let saved = saved.into_iter().map(|one| (one.project.clone(), one));
        let mut saved: BTreeMap<String, Saved> = saved.collect();
        let reader = open_reader_within(home, LOCKED).map_err(|why| cause(&why))?;
        let mut followed = BTreeMap::new();
        if let Some(reader) = &reader {
            followed.extend(track::read_all(reader).map_err(|why| cause(&why))?);
            for project in commands::projects(reader).map_err(|why| cause(&why))? {
                let none = Saved::new(&project);
                saved.entry(project).or_insert(none);
            }
        }
        saved.retain(|project, _| only.is_none_or(|only| only == project));
        let mut all = Vec::new();
        for (project, saved) in saved {
            let mut tracked = followed.remove(&project).unwrap_or_default();
            let newest = reader
                .as_ref()
                .and_then(|reader| self.newest((home, reader), &saved, &mut tracked, config));
            let worktree = reader
                .as_ref()
                .and_then(|reader| checkout(reader, &project));
            all.extend(newest.or_else(|| saved.looked()).map(|snapshot| Current {
                project,
                snapshot,
                tracked,
                worktree,
            }));
        }
        all.sort_by_key(|one| (Reverse(one.snapshot.read_at_ms), one.project.clone()));
        Ok(all)
    }

    /// What the history says after the project's newest command, when nobody looked since that
    /// ended, with that look in `tracked`. `None` leaves the saved look as the newest one.
    fn newest(
        &mut self,
        (home, reader): (&Path, &Reader),
        saved: &Saved,
        tracked: &mut Vec<Tracked>,
        config: ReadConfig<'_>,
    ) -> Option<Snapshot> {
        let since = saved.snapshot.read_at_ms;
        let newest = Newest::find(reader, &saved.project, since).ok()??;
        let known = self.looked.get(&saved.project);
        let snapshot = match known.filter(|(command, _)| *command == newest.command) {
            Some((_, snapshot)) => snapshot.clone(),
            None => {
                let looked = newest.look(home, saved, config(&newest.worktree));
                // A history that is too much to read is not read again until something changes.
                let snapshot = looked.unwrap_or_else(|| saved.snapshot.clone());
                let kept = (newest.command.clone(), snapshot.clone());
                self.looked.insert(saved.project.clone(), kept);
                snapshot
            }
        };
        let looked = snapshot.read_at_ms == newest.ended_ms;
        looked.then(|| {
            track::observe(tracked, &snapshot.suggestions, &newest.refresh());
            snapshot
        })
    }
}

/// The folder where `project`'s newest run or gate ran.
pub fn checkout(reader: &Reader, project: &str) -> Option<PathBuf> {
    let newest = Newest::find(reader, project, 0).ok()??;
    Some(newest.worktree)
}

fn cause(why: &Diagnostic) -> String {
    why.cause.clone()
}

#[cfg(test)]
mod tests;
