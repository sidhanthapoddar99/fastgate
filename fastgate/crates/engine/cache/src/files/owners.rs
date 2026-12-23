//! Which rules of the config decide whose each listed file is. The answer depends on the list and the config
//! alone, so one look works it out once for all its targets, and a later look at the same list
//! takes it over.

use super::Stop;
use super::pool::each;
use crate::declared::{Owned, deciding};
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::select::Compiled;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

pub(super) struct Owners {
    compiled: Compiled,
    paths: Arc<Vec<String>>,
    untracked: Arc<BTreeSet<String>>,
    /// The rules for each of `paths`.
    rules: Vec<Vec<usize>>,
    /// For each `parts` target that leads files to its parts, the places of those files. All its
    /// parts share one answer.
    suites: Vec<OnceLock<Arc<BTreeSet<usize>>>>,
}

impl Owners {
    /// The answers for a project in the folder `prefix`.
    pub(super) fn of(
        (compiled, prefix): (&Compiled, &Path),
        (paths, untracked): (&Arc<Vec<String>>, &Arc<BTreeSet<String>>),
        earlier: Option<&Arc<Self>>,
        until: Instant,
    ) -> Result<Arc<Self>, Stop> {
        // A rule is known by its place, which means the same only in the same config.
        let same = |earlier: &&Arc<Self>| {
            std::ptr::eq(earlier.compiled.model(), compiled.model())
                && earlier.paths == *paths
                && earlier.untracked == *untracked
        };
        if let Some(earlier) = earlier.filter(same) {
            return Ok(Arc::clone(earlier));
        }
        let _timer = fastgate_base::trace::span("cache_owners");
        let (config, folder) = (compiled.clone(), prefix.to_owned());
        let loose = Arc::clone(untracked);
        let rules = each(Arc::clone(paths), until, move |path: &String| {
            let tracking = Tracking::of(loose.contains(path));
            deciding((&config, &folder), Path::new(path), tracking)
        });
        let suites = compiled.leads().suites().iter();
        Ok(Arc::new(Self {
            compiled: compiled.clone(),
            paths: Arc::clone(paths),
            untracked: Arc::clone(untracked),
            rules: rules.into_iter().collect::<Option<_>>().ok_or(Stop::Late)?,
            suites: suites.map(|_| OnceLock::new()).collect(),
        }))
    }

    /// The rules that decide whose the file at the place `at` of the list is.
    pub(super) fn deciding(&self, at: usize) -> &[usize] {
        &self.rules[at]
    }

    /// Whether the file at a place of the list leads to the targets of `owned`.
    pub(super) fn given(self: &Arc<Self>, owned: &Arc<Owned>) -> impl Fn(usize) -> bool + use<> {
        let suites = owned.suites().map(|(suite, takes)| {
            let places = self.suites[suite].get_or_init(|| {
                let files = self.paths.iter().zip(&self.rules).enumerate();
                let taken = files.filter(|(_, (path, rules))| takes(Path::new(path), rules));
                Arc::new(taken.map(|(at, _)| at).collect())
            });
            Arc::clone(places)
        });
        let suites: Vec<_> = suites.collect();
        let (owners, owned) = (Arc::clone(self), Arc::clone(owned));
        move |at| {
            owned.takes(Path::new(&owners.paths[at]), &owners.rules[at])
                || suites.iter().any(|places| places.contains(&at))
        }
    }
}
