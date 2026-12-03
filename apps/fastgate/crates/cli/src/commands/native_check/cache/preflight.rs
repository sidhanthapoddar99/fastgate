//! Verify native cache roots before accessing an ordinary verdict store.

use super::{Observation, Reuse};
use fastgate_config::Loaded;
use fastgate_lint::{Job, run::CacheLaunch};
use std::collections::BTreeMap;

pub(super) type Launches = BTreeMap<String, Result<CacheLaunch, String>>;

pub(super) fn check(
    loaded: &Loaded,
    observed: &Observation,
    jobs: &[Job<'_>],
    reuse: Reuse,
) -> (Reuse, Launches) {
    if !matches!(reuse, Reuse::Enabled) {
        return (reuse, BTreeMap::new());
    }
    // Register each cache launch's roots before the metadata scan or any store access.
    let launches = jobs
        .iter()
        .filter_map(|job| {
            let name = &job.unit.name;
            let watch = observed.cache_paths.get(name)?;
            let launch = fastgate_lint::run::cache_launch(
                job.unit,
                &loaded.root,
                &watch.configs,
                Some(&observed.receipts),
            );
            Some((name.clone(), launch))
        })
        .collect();
    if !observed.receipts.legacy_can_reuse() {
        return (
            Reuse::Bypassed("absence of FIFOs could not be proved before legacy reuse"),
            BTreeMap::new(),
        );
    }
    (reuse, launches)
}
