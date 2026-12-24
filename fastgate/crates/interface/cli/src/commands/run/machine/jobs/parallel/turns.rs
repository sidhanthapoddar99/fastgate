//! Which targets build in one folder that holds one build at a time. They take turns:
//!
//! - Commands of a tool that keeps no second build out of its folder. Where the build ends inside a
//!   command nobody sees, so a turn lasts as long as its command.
//! - Targets whose runner keeps the folder to itself until its last test has ended. The second one
//!   would only wait for it, with its threads held.

use super::super::super::again;
use crate::commands::run::Stands;
use fastgate_run::language::Languages;
use fastgate_run::verdict_cache::built_in;
use fastgate_workspace::config::{JobId, Loaded, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The folders that each target builds in.
#[derive(Default)]
pub(super) struct Turns(BTreeMap<JobId, BTreeSet<PathBuf>>);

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
                return built_in(&words, run.cwd.as_deref().unwrap_or(root), &run.env);
            }
            let env = || {
                let (leaf, place) = (again::leaf(config, id), (root, config, languages));
                Some(again::keyed_leaf(leaf, (lease, Stands::Inside), place)?.1)
            };
            let language = languages.of(run);
            let folder = language.and_then(|language| language.build_folder(root, run, &env));
            folder.into_iter().collect()
        };
        Self(leaves.map(|id| (id.clone(), folders(id))).collect())
    }

    /// The folders that `leaves` build in.
    pub(super) fn taken<'a, 'i>(
        &'a self,
        leaves: impl Iterator<Item = &'i JobId>,
    ) -> BTreeSet<&'a Path> {
        let folders = leaves.filter_map(|id| self.0.get(id)).flatten();
        folders.map(PathBuf::as_path).collect()
    }

    /// Whether `id` builds in none of the folders `taken`.
    pub(super) fn free(&self, id: &JobId, taken: &BTreeSet<&Path>) -> bool {
        self.taken([id].into_iter()).is_disjoint(taken)
    }

    /// Takes the folders of `id` when they are all [`Self::free`], and says whether they were.
    pub(super) fn take<'a>(&'a self, id: &JobId, taken: &mut BTreeSet<&'a Path>) -> bool {
        let free = self.free(id, taken);
        if free {
            taken.extend(self.taken([id].into_iter()));
        }
        free
    }
}
