//! Which commands build in one folder with a tool that keeps no second build out of it. They take
//! turns. Where the build ends inside a command nobody sees, so a turn lasts as long as its command.

use fastgate_run::verdict_cache::built_in;
use fastgate_workspace::config::{JobId, Loaded, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The folders that each command builds in.
#[derive(Default)]
pub(super) struct Turns(BTreeMap<JobId, BTreeSet<PathBuf>>);

impl Turns {
    pub(super) fn of<'i>(loaded: &Loaded, leaves: impl Iterator<Item = &'i JobId>) -> Self {
        let folders = |id: &JobId| {
            let run = &loaded.config.runs[id.run_name()];
            let command = matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_));
            let words: Vec<_> = run.kind.arguments().filter(|_| command).cloned().collect();
            let from = run.cwd.as_deref().unwrap_or(&loaded.root);
            (id.clone(), built_in(&words, from, &run.env))
        };
        Self(leaves.map(folders).collect())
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
