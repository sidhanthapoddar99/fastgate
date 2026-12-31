//! A single check asks the queue for its threads. A group shares them after admission.
//! Both use the same estimate of how much work each check can take.

use super::{Home, Work};
use fastgate_analytics::timings::{self, Dispatch};
use fastgate_run::contract::Filter;
use fastgate_run::session::kept_filter;
use fastgate_run::width::pieces;
use std::cell::LazyCell;
use std::collections::BTreeMap;
use std::num::NonZeroU32;

#[derive(Default)]
pub(in crate::commands::run::machine) struct Counts {
    /// Median full-run duration and work by selected target.
    pub(super) times: BTreeMap<String, Dispatch>,
    /// How many pieces of a suite the filter leaves for its workers.
    pub(super) pieces: BTreeMap<String, NonZeroU32>,
}

impl Counts {
    pub(in crate::commands::run::machine) fn cases(&self, target: &str) -> Option<NonZeroU32> {
        self.pieces
            .get(target)
            .copied()
            .or_else(|| self.times.get(target)?.cases)
    }
}

impl Work<'_> {
    /// Each target once, with whether it runs in parts. A file filter can give a count
    /// even before the first run has made a store.
    pub(in crate::commands::run::machine) fn counts(
        &self,
        home: &Home,
        targets: BTreeMap<&str, bool>,
    ) -> Counts {
        let mut counts = Counts::default();
        let reader = timings::open_reader(home).ok().flatten();
        let project = self.project.as_str();
        let Some(filter @ (Filter::Holds(_) | Filter::Case(_))) = self.filter else {
            if let Some(reader) = reader {
                counts.times =
                    timings::dispatch_stats(&reader, project, targets).unwrap_or_default();
            }
            return counts;
        };
        let config = &self.loaded.config;
        let text = LazyCell::new(|| kept_filter(config, filter).shown(str::to_owned));
        let mut note = |name: &str, sample: Option<&mut timings::Sample<'_>>| {
            let names = || {
                sample
                    .and_then(|s| s.newest_cases(&text).ok())
                    .unwrap_or_default()
            };
            if let Some(count) = pieces(&self.loaded.root, &config.runs[name], filter, names) {
                counts.pieces.insert(name.to_owned(), count);
            }
        };
        if let Some(reader) = reader {
            counts.times = timings::dispatch_with(&reader, project, targets, |name, sample| {
                note(name, Some(sample))
            })
            .unwrap_or_default();
        } else {
            for name in targets.keys() {
                note(name, None);
            }
        }
        counts
    }
}
