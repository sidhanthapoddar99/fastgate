//! Which targets build in one folder that holds one build at a time. They take turns:
//!
//! - Commands of a tool that keeps no second build out of its folder. Where the build ends inside a
//!   command nobody sees, so a turn lasts as long as its command.
//! - Targets whose runner keeps the folder to itself until its last test has ended. The second one
//!   would only wait for it, with its threads held.

use crate::commands::run::{Stands, keyed_leaf};
use fastgate_run::language::Languages;
use fastgate_run::verdict_cache::built_in;
use fastgate_workspace::config::{JobId, Loaded, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A build excludes both readers and writers. Two tests can read the same libraries.
#[derive(Default)]
pub(super) struct Turns(BTreeMap<JobId, Folders<PathBuf>>);

pub(super) struct Folders<P> {
    builds: BTreeSet<P>,
    tests: BTreeSet<P>,
}

impl<'a> Folders<&'a Path> {
    fn add(&mut self, folders: &'a Folders<PathBuf>) {
        self.builds
            .extend(folders.builds.iter().map(PathBuf::as_path));
        self.tests
            .extend(folders.tests.iter().map(PathBuf::as_path));
    }
}

impl Turns {
    /// `lease` holds the variables that the run's lease gives each of its `leaves`.
    pub(super) fn of<'i>(
        loaded: &Loaded,
        languages: &Languages<'_>,
        lease: &[(String, String)],
        leaves: impl Iterator<Item = &'i JobId>,
    ) -> Self {
        let (root, config) = (loaded.root.as_path(), &loaded.config);
        let folders = |id: &JobId| {
            let run = &config.runs[id.run_name()];
            if matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_)) {
                let words: Vec<_> = run.kind.arguments().cloned().collect();
                let mut tests = BTreeSet::new();
                let from = run.cwd.as_deref().unwrap_or(root);
                let builds = built_in(&words, from, &run.env, &mut tests);
                return Folders { builds, tests };
            }
            let env = || {
                let place = (root, config, languages);
                Some(keyed_leaf(id.run_name(), (lease, Stands::Inside), place)?.1)
            };
            let language = languages.of(run);
            let folder = language.and_then(|language| language.build_folder(root, run, &env));
            Folders {
                builds: folder.into_iter().collect(),
                tests: BTreeSet::new(),
            }
        };
        Self(leaves.map(|id| (id.clone(), folders(id))).collect())
    }

    /// The folders that `leaves` hold.
    pub(super) fn taken<'a, 'i>(
        &'a self,
        leaves: impl Iterator<Item = &'i JobId>,
    ) -> Folders<&'a Path> {
        let mut taken = Folders {
            builds: BTreeSet::new(),
            tests: BTreeSet::new(),
        };
        for folders in leaves.filter_map(|id| self.0.get(id)) {
            taken.add(folders);
        }
        taken
    }

    /// Whether `id` can use its folders beside the active jobs.
    pub(super) fn free(&self, id: &JobId, taken: &Folders<&Path>) -> bool {
        let Some(own) = self.0.get(id) else {
            return true;
        };
        let writes = |path: &PathBuf| taken.builds.contains(path.as_path());
        !own.builds.iter().chain(&own.tests).any(writes)
            && !own.builds.iter().any(|p| taken.tests.contains(p.as_path()))
    }

    /// Takes the folders of `id` when they are all [`Self::free`], and says whether they were.
    pub(super) fn take<'a>(&'a self, id: &JobId, taken: &mut Folders<&'a Path>) -> bool {
        let free = self.free(id, taken);
        if free && let Some(folders) = self.0.get(id) {
            taken.add(folders);
        }
        free
    }
}
