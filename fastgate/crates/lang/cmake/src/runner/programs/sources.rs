//! The files that the build makes and its compilers read, such as a generated test. The bytes of
//! the programs hold what stands in them, so in a test's working folder only their names count. A
//! test may open one too, so they are watched while the tests run: one that was opened counts by
//! its content from the next run on.

use super::super::call::Place;
use crate::folder::OPENED;
use fastgate_reuse::observe::{Observer, Watched};
use fastgate_run::CaseId;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) struct Sources {
    pub files: BTreeSet<PathBuf>,
    watch: Option<Observer>,
}

impl Sources {
    /// Those in the working folders of the tests `ids` that no test opened yet.
    pub(super) fn of(place: &Place<'_>, ids: &[CaseId]) -> Self {
        let dir = &place.built.dir;
        let opened = std::fs::read_to_string(dir.with_file_name(OPENED)).unwrap_or_default();
        let opened: BTreeSet<&str> = opened.lines().collect();
        let folders = ids.iter().filter_map(|id| place.tests.folder(id));
        let folders: BTreeSet<PathBuf> = folders.collect();
        let made = place.built.made.iter();
        let made = made.filter(|name| !opened.contains(name.as_str()));
        let files = made.map(|name| dir.join(name));
        let files = files.filter(|file| file.ancestors().any(|above| folders.contains(above)));
        Self {
            files: files.collect(),
            watch: None,
        }
    }

    /// These with the watch, which begins right before the tests.
    pub(super) fn watched(mut self) -> Self {
        let files: Vec<PathBuf> = self.files.iter().cloned().collect();
        self.watch = Some(Observer::arm(Watched {
            roots: &[],
            files: &files,
            prune: &|_| false,
            cache: None,
            listing: None,
        }));
        self
    }

    /// Ends the watch after the tests. Gives the files that one opened, by their paths from the
    /// build folder `dir`, or every file when not all could be watched, and notes them for the next
    /// run.
    pub(super) fn opened(&mut self, dir: &Path) -> Vec<String> {
        let Some(observed) = self.watch.take().map(Observer::finish) else {
            return Vec::new();
        };
        let all = !observed.gaps.is_empty();
        let seen = [&observed.stable, &observed.changed];
        let opened = self.files.iter();
        let opened = opened.filter(|file| all || seen.iter().any(|seen| seen.contains(*file)));
        let opened = opened.filter_map(|file| file.strip_prefix(dir).ok()?.to_str());
        let opened: Vec<String> = opened.map(|name| format!("{name}\n")).collect();
        if !opened.is_empty() {
            // Without the note the next run sees the file opened again, and keeps no pass either.
            let mut options = std::fs::File::options();
            let list = options.create(true).append(true);
            let _ = list.open(dir.with_file_name(OPENED)).and_then(|mut list| {
                std::io::Write::write_all(&mut list, opened.concat().as_bytes())
            });
        }
        opened
    }
}
