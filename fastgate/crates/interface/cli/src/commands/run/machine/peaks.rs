//! Each parallel leaf has its own run ID and is target zero of that run. Keep the maximum
//! while it runs and fold in its completed report before its slice disappears.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Samples {
    active: BTreeMap<String, BTreeMap<String, PathBuf>>,
    measured: BTreeMap<String, u64>,
}

impl Samples {
    pub(super) fn observe(
        &mut self,
        target: &str,
        run: &str,
        peak: Option<u64>,
        worker: Option<PathBuf>,
    ) {
        let active = self.active.entry(target.to_owned()).or_default();
        match peak {
            Some(bytes) => {
                active.remove(run);
                let known = self.measured.entry(target.to_owned()).or_default();
                *known = (*known).max(bytes);
            }
            None => {
                if let Some(dir) = worker {
                    active.insert(run.to_owned(), dir);
                }
            }
        }
    }
    pub(super) fn running(&self, target: &str) -> impl Iterator<Item = (&str, &Path)> {
        self.active
            .get(target)
            .into_iter()
            .flatten()
            .map(|(run, dir)| (run.as_str(), dir.as_path()))
    }
    pub(super) fn peak(&self, target: &str) -> Option<u64> {
        self.measured.get(target).copied()
    }
}
