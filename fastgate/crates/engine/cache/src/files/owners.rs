//! Which rules of the config decide whose each listed file is. The answer depends on the list and the config
//! alone, so one look works it out once for all its targets, and a later look at the same list
//! takes it over.

use super::Stop;
use super::pool::each;
use crate::declared::Owned;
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
    /// `None` where nothing leads to the targets of `owned`, so nobody asks.
    pub(super) fn of(
        owned: &Arc<Owned>,
        (paths, untracked): (&Arc<Vec<String>>, &Arc<BTreeSet<String>>),
        earlier: Option<&Arc<Self>>,
        until: Instant,
    ) -> Result<Option<Arc<Self>>, Stop> {
        if owned.nothing() {
            return Ok(None);
        }
        let compiled = owned.compiled();
        // A rule is known by its place, which means the same only in the same config.
        let same = |earlier: &&Arc<Self>| {
            std::ptr::eq(earlier.compiled.model(), compiled.model())
                && earlier.paths == *paths
                && earlier.untracked == *untracked
        };
        if let Some(earlier) = earlier.filter(same) {
            return Ok(Some(Arc::clone(earlier)));
        }
        let _timer = fastgate_base::trace::span("cache_owners");
        let (by, loose) = (Arc::clone(owned), Arc::clone(untracked));
        let rules = each(Arc::clone(paths), until, move |path: &String| {
            by.deciding(Path::new(path), Tracking::of(loose.contains(path)))
        });
        let suites = compiled.leads().suites().iter();
        Ok(Some(Arc::new(Self {
            compiled: compiled.clone(),
            paths: Arc::clone(paths),
            untracked: Arc::clone(untracked),
            rules: rules.into_iter().collect::<Option<_>>().ok_or(Stop::Late)?,
            suites: suites.map(|_| OnceLock::new()).collect(),
        })))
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
