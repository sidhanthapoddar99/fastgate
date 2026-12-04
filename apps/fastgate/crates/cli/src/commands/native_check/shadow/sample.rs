//! Close a definitive sampled disagreement when no recorder or writer was available.

use super::{Scope, cache, credit::Sample};
use fastgate_lint::{Status, UnitResult};
use fastgate_passes::Store;
use fastgate_tree::{Counts, Digest};

pub(super) const DISAGREED: &str = "the sampled native verdict disagreed with the stored pass";

pub(super) struct Unrecorded {
    target: String,
    weak: Digest,
    generation: u64,
}

pub(super) struct SampleVerdict {
    weak: Digest,
    generation: u64,
    counts: Counts,
    version: Option<String>,
}

impl SampleVerdict {
    pub(super) fn of(sample: &Sample) -> Self {
        let record = &sample.prediction.record;
        Self {
            weak: record.weak,
            generation: sample.generation,
            counts: record.counts,
            version: record.version.clone(),
        }
    }

    pub(super) fn dissent(self, unit: &str, result: Option<&UnitResult>) -> Option<Unrecorded> {
        result
            .filter(|result| disagrees(result, self.counts, self.version.as_deref()))
            .map(|_| Unrecorded {
                target: unit.to_owned(),
                weak: self.weak,
                generation: self.generation,
            })
    }
}

impl Unrecorded {
    pub(super) fn of(
        unit: &str,
        result: Option<&UnitResult>,
        sample: Sample,
        cache: &mut cache::Cache<'_>,
    ) -> Option<Self> {
        if let Some(dissent) = SampleVerdict::of(&sample).dissent(unit, result) {
            Some(dissent)
        } else {
            cache.tree_settled(
                unit,
                "not-stored",
                "the sampled rerun could not be compared without a recorded verdict",
            );
            None
        }
    }

    fn quarantine(&self, store: &Store) -> Result<(), String> {
        if self.generation != store.generation() {
            return Err("the sampled store generation changed".into());
        }
        store
            .quarantine(&self.weak, DISAGREED)
            .map_err(|why| why.cause)?;
        Ok(())
    }
}

fn disagrees(result: &UnitResult, counts: Counts, version: Option<&str>) -> bool {
    match result.status() {
        Status::Failed => true,
        Status::Passed => {
            !result.findings().is_empty()
                || !result.problems().is_empty()
                || result.files() as u64 != counts.files
                || result.checked() as u64 != counts.checked
                || result.version.as_deref() != version
        }
        Status::NotRun => false,
    }
}

pub(super) fn finish(scope: &Scope<'_>, pending: Vec<Unrecorded>, cache: &mut cache::Cache<'_>) {
    cache.landing_sample_disagreement |= !pending.is_empty();
    let store = fastgate_reuse::open_existing_store(scope.home, scope.project)
        .map_err(|why| why.cause)
        .and_then(|store| {
            store.ok_or_else(|| "the sampled tree store could not be reopened".into())
        });
    for sample in pending {
        match store
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|store| sample.quarantine(store))
        {
            Ok(()) => cache.tree_settled(&sample.target, "quarantined", DISAGREED),
            Err(why) => cache.tree_settled(&sample.target, "not-stored", &why),
        }
    }
}
