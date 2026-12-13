//! Which ready targets start first when the run has more of them than threads. The one that takes
//! longest goes first, because a long test that starts last keeps the whole run waiting for it alone.

use super::{Batch, Driver, leaf};
use fastgate_analytics::timings;
use fastgate_base::RunId;
use fastgate_run::session::graph::{Graph, State};
use fastgate_workspace::config::{JobId, RunKind};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

impl Driver<'_, '_> {
    /// How long each target that waits takes at least, however many threads it gets, from its
    /// newest full run. Rust targets run their cases on each other's threads, so theirs is their
    /// longest case; any other target's is its usual time. Empty when every target starts at once.
    /// The order is only a help, so a history that cannot be read gives no time and stops nothing.
    pub(super) fn least_times(&self, graph: &Graph<RunId>) -> BTreeMap<String, Duration> {
        let waiting = |id: &&JobId| graph.state(id) == Some(State::Ready);
        if !self.parallel || graph.nodes().filter(waiting).count() <= self.width as usize {
            return BTreeMap::new();
        }
        let Ok(Some(reader)) = timings::open_reader(self.home) else {
            return BTreeMap::new();
        };
        let project = self.work.project.as_str();
        let targets = graph.nodes().filter(waiting).filter_map(|id| leaf(id).ok());
        targets
            .filter_map(|(target, _)| {
                let least = match self.work.loaded.config.runs.get(target)?.kind {
                    RunKind::Rust(_) => timings::longest_case(&reader, project, target).ok()??,
                    _ => {
                        let usual = timings::target_stats(&reader, project, target).ok()??;
                        Duration::from_secs_f64(usual.p50_ms / 1000.0)
                    }
                };
                Some((target.to_owned(), least))
            })
            .collect()
    }
}

/// The ready leaves, the longest first. A target with no history goes before them, because a short
/// one costs little there and a long one at the end costs its whole time. Equal ones keep the
/// graph's order.
pub(super) fn longest_first(batch: &Batch) -> Vec<&JobId> {
    let ready = |id: &&JobId| batch.graph.state(id) == Some(State::Ready);
    let mut ready: Vec<&JobId> = batch.graph.nodes().filter(ready).collect();
    ready.sort_by_key(|id| {
        let least = leaf(id)
            .ok()
            .and_then(|(target, _)| batch.least.get(target));
        Reverse(least.copied().unwrap_or(Duration::MAX))
    });
    ready
}
