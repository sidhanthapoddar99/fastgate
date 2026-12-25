//! The checks that are not green in this checkout, although no change leads to them.

use super::Found;
use fastgate_cache::ordinary::Results;
use fastgate_cache::ordinary::not_green::NotGreen;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Rung, Unseen};
use std::collections::{BTreeMap, BTreeSet};

/// The checks whose last end in this checkout was not green.
#[derive(Default)]
pub(super) struct Known {
    /// A linter that was asked over some files alone is here once for each of them that is still
    /// there.
    pub(super) found: Vec<Found>,
    /// The packages that a Rust target was not green in, where that is known.
    pub(super) packages: BTreeMap<String, BTreeSet<String>>,
}

impl Known {
    pub(super) fn read(loaded: &Loaded, store: &Results) -> Self {
        let model = &loaded.config.model;
        let over_files = |name: &str| {
            let target = model.targets.get(name);
            target.is_some_and(|it| it.rung != Rung::Test)
        };
        let parts = model.parts.values().flatten();
        let checks: BTreeSet<_> = model.targets.keys().chain(parts).collect();
        let mut all = Self::default();
        for check in checks {
            let Some(NotGreen { since_ms, parts }) = store.not_green(&loaded.root, check) else {
                continue;
            };
            let one = |path| Found {
                target: check.clone(),
                path,
                by: Unseen::NotGreen { since_ms },
                kept_by: None,
            };
            let there = |file: &String| loaded.root.join(file).exists();
            match parts {
                Some(files) if over_files(check) => {
                    let files = files.into_iter().filter(there);
                    all.found.extend(files.map(|file| one(Some(file))));
                }
                parts => {
                    all.found.push(one(None));
                    all.packages
                        .extend(parts.map(|parts| (check.clone(), parts)));
                }
            }
        }
        all
    }
}
