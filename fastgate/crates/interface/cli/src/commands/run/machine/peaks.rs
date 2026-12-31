//! Each parallel leaf has its own run ID and is target zero of that run. Keep the maximum
//! while it runs and fold in its completed report before its slice disappears.
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Samples {
    active: BTreeMap<String, BTreeSet<String>>,
    measured: BTreeMap<String, u64>,
}

impl Samples {
    pub(super) fn observe(&mut self, target: &str, run: &str, peak: Option<u64>) {
        let active = self.active.entry(target.to_owned()).or_default();
        match peak {
            Some(bytes) => {
                active.remove(run);
                let known = self.measured.entry(target.to_owned()).or_default();
                *known = (*known).max(bytes);
            }
            None => {
                active.insert(run.to_owned());
            }
        }
    }
    pub(super) fn running(&self, target: &str) -> impl Iterator<Item = &str> {
        self.active
            .get(target)
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
    pub(super) fn peak(&self, target: &str) -> Option<u64> {
        self.measured.get(target).copied()
    }
}
