//! Which ready targets start first, and how much work the ready and the running ones have. The one
//! that takes longest goes first, because a long test that starts last keeps the whole run waiting
//! for it alone.

use super::{Batch, Driver};
use fastgate_analytics::timings::{self, Dispatch};
use fastgate_base::RunId;
use fastgate_run::session::graph::{Graph, State};
use fastgate_run::width::Held;
use fastgate_workspace::config::JobId;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;

impl Driver<'_, '_> {
    /// A target's full elapsed time includes the build and all of its cases.
    /// Look up a parent once even when several parts are waiting for it.
    pub(super) fn times(&self, graph: &Graph<RunId>) -> BTreeMap<String, Dispatch> {
        let waiting = graph
            .nodes()
            .filter(|id| graph.state(id) == Some(State::Ready));
        let targets: std::collections::BTreeSet<_> = waiting.map(|id| id.names().0).collect();
        // A target alone has nobody to stand before. Its tests still say how much it can use.
        let runs = &self.work.loaded.config.runs;
        let counts = |name: &&str| runs[*name].kind.bounded_by_cases();
        if targets.len() < 2 && !targets.iter().any(counts) {
            return BTreeMap::new();
        }
        let Ok(Some(reader)) = timings::open_reader(self.home) else {
            return BTreeMap::new();
        };
        timings::dispatch_stats(&reader, self.work.project.as_str(), targets).unwrap_or_default()
    }
}

/// How long the job takes on one thread. The work of a parent is no part's own.
pub(super) fn work(times: &BTreeMap<String, Dispatch>, id: &JobId) -> Option<Duration> {
    let JobId::Target(name) = id else { return None };
    times.get(name).map(|hint| hint.work)
}

/// The most tests that a full run of the job had. The count of a parent is no part's own.
pub(super) fn cases(times: &BTreeMap<String, Dispatch>, id: &JobId) -> Option<NonZeroU32> {
    let JobId::Target(name) = id else { return None };
    times.get(name)?.cases
}

/// Whether the job ends before any thread in use comes free, when it takes `times` as long as it
/// usually does: beside both the jobs that run and `beside`, one that was chosen in this wave.
/// Where nothing runs, no thread will come free, so a wait would never end. Nobody knows how long
/// the shared steps go on, so beside them no job starts on fewer threads than it waits for, which is
/// when it takes more than its usual time.
pub(super) fn ends_first(
    batch: &Batch,
    (id, beside): (&JobId, Option<&JobId>),
    times: u32,
    active: &std::cell::OnceCell<Duration>,
) -> bool {
    let active = *active.get_or_init(|| window(batch));
    if times > 1 && batch.preparing.is_some() {
        return false;
    }
    if beside.is_none() && active == Duration::MAX {
        return true;
    }
    let wall = |job: &JobId| batch.times.get(job.names().0).map(|hint| &hint.wall);
    wall(id).is_some_and(|time| {
        let lead = beside.map_or(Some(&Duration::MAX), wall);
        fits(time.saturating_mul(times), lead, active)
    })
}

/// Whether the suite `id` may start before an earlier one that waits for its slots: only while
/// another suite holds them for longer than `id` runs. Test cases end soon, so a suite that waits for
/// them alone lets none pass.
pub(super) fn passes(batch: &Batch, id: &JobId, active: &std::cell::OnceCell<Duration>) -> bool {
    batch.shares.iter().any(|(_, share)| share.held() > Some(0))
        && ends_first(batch, (id, None), 1, active)
}

/// The threads that the run's targets and its shared steps hold, and for how long they still do.
/// A target that ended and whose processes did not has no work left.
pub(super) fn held(batch: &Batch) -> Vec<Held> {
    let shares = batch.shares.iter().filter_map(|(id, share)| {
        let threads = share.held()?;
        let works = threads > 0 && batch.active.contains_key(id);
        let left = if works {
            left(batch, id)
        } else {
            Some(Duration::ZERO)
        };
        Some(Held {
            threads,
            left: left.map(|time| time.saturating_mul(threads)),
        })
    });
    let steps = batch.preparing.iter().map(|(threads, _)| Held {
        threads: *threads,
        left: None,
    });
    shares.chain(steps).collect()
}

/// How long a running job still takes when it takes its usual time, and `None` when nobody knows
/// that.
fn left(batch: &Batch, id: &JobId) -> Option<Duration> {
    let hint = batch.times.get(id.names().0)?;
    Some(hint.wall.saturating_sub(batch.spans[id].start.elapsed()))
}

/// The earliest expected release among the suites already running. Jobs chosen
/// in this wave are longest first, so a shorter one can finish alongside them.
/// An unknown or overdue active job may release its threads immediately.
fn window(batch: &Batch) -> Duration {
    let holds = |id: &&JobId| batch.shares.get(*id).and_then(super::TargetShare::held) > Some(0);
    let running = batch.active.keys().filter(holds);
    running
        .map(|id| left(batch, id).unwrap_or_default())
        .min()
        .unwrap_or(Duration::MAX)
}

/// If the first chosen job has no measurement,
/// it could finish immediately, just like a running job with no history.
fn fits(duration: Duration, lead: Option<&Duration>, active: Duration) -> bool {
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
