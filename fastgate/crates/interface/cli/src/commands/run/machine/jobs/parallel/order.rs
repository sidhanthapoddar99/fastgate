//! Which ready targets start first when their minimum widths exceed the grant. The one that takes
//! longest goes first, because a long test that starts last keeps the whole run waiting for it alone.

use super::{Batch, Driver};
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
        if !self.parallel
            || !contended(
                self.width,
                graph.nodes().filter(waiting).map(|id| {
                    fastgate_run::width::leaf_width(
                        &self.work.loaded.config.runs[id.run_name()].kind,
                    )
                    .0
                }),
            )
        {
            return BTreeMap::new();
        }
        let Ok(Some(reader)) = timings::open_reader(self.home) else {
            return BTreeMap::new();
        };
        let project = self.work.project.as_str();
        let targets = graph.nodes().filter(waiting).map(|id| id.names().0);
        targets
            .filter_map(|target| {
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
        let least = batch.least.get(id.names().0);
        Reverse(least.copied().unwrap_or(Duration::MAX))
    });
    ready
}

fn contended(width: u32, mut demand: impl Iterator<Item = u32>) -> bool {
    demand.try_fold(width, u32::checked_sub).is_none()
}

#[test]
fn order_by_duration_when_threads_not_job_count_exceed_capacity() {
    assert!(contended(8, [4, 5].into_iter()));
    assert!(!contended(8, [4, 4].into_iter()));
    assert!(contended(u32::MAX, [u32::MAX, 1].into_iter()));
}

/// The earliest expected release among the jobs already running. Jobs chosen
/// in this wave are longest first, so a shorter one can finish alongside them.
/// An unknown or overdue active job may release its threads immediately.
pub(super) fn window(batch: &Batch) -> Duration {
    let now = std::time::Instant::now();
    batch
        .active
        .keys()
        .map(|id| {
            let Some(time) = batch.least.get(id.names().0) else {
                return Duration::ZERO;
            };
            time.saturating_sub(now.saturating_duration_since(batch.spans[id].start))
        })
        .min()
        .unwrap_or(Duration::MAX)
}

/// Unknown targets sort first. If the first chosen job has no measurement,
/// it could finish immediately, just like a running job with no history.
pub(super) fn fits(duration: Duration, lead: Option<&Duration>, active: Duration) -> bool {
    !duration.is_zero() && lead.is_some_and(|time| duration <= active.min(*time))
}

#[test]
fn backfill_respects_an_unknown_first_wave_and_the_active_deadline() {
    let candidate = Duration::from_secs(50);
    let known = Duration::from_secs(60);
    assert!(!fits(candidate, None, Duration::MAX));
    assert!(fits(candidate, Some(&known), Duration::MAX));
    assert!(!fits(candidate, Some(&known), Duration::from_secs(49)));
    assert!(!fits(Duration::ZERO, Some(&known), Duration::ZERO));
}
