//! Which ready targets start first, and how much work the ready and the running ones have. The one
//! that takes longest goes first, because a long test that starts last keeps the whole run waiting
//! for it alone.

use super::{Batch, Driver};
use fastgate_analytics::timings::{self, Dispatch};
use fastgate_base::RunId;
use fastgate_run::session::graph::{Graph, State};
use fastgate_run::width::Held;
use fastgate_workspace::config::{JobId, RunKind};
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
        // Each one, and whether it has parts, which then start apart.
        let named = waiting.map(|id| (id.names().0, id.names().1.is_some()));
        let targets: BTreeMap<_, _> = named.collect();
        // A job alone has nobody to stand before. Its tests still say how much it can use.
        let runs = &self.work.loaded.config.runs;
        let counts = |(name, parts): (&&str, &bool)| *parts || runs[*name].kind.bounded_by_cases();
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
    let (name, part) = id.names();
    let hint = times.get(name)?;
    part.map_or(Some(hint.work), |part| hint.parts.get(part).copied())
}

/// Whether the [`work`] of the job is only the least that it takes. The times of a part's tests leave
/// out how long its tool starts and loads their files, which can be most of it. A command is its own
/// test, so its time has everything.
pub(super) fn takes_more(id: &JobId, kind: &RunKind) -> bool {
    let command = matches!(kind, RunKind::Command { junit: false, .. });
    matches!(id, JobId::Part { .. }) && !command
}

/// How long the job usually takes. A part takes no longer than its tests one after another, and no
/// longer than its target.
fn wall(times: &BTreeMap<String, Dispatch>, id: &JobId) -> Option<Duration> {
    let whole = times.get(id.names().0)?.wall;
    match id {
        JobId::Target(_) => Some(whole),
        JobId::Part { .. } => work(times, id).map(|tests| tests.min(whole)),
    }
}

/// The most tests that a full run of the job had. The count of a parent is no part's own.
pub(super) fn cases(times: &BTreeMap<String, Dispatch>, id: &JobId) -> Option<NonZeroU32> {
    let JobId::Target(name) = id else { return None };
    times.get(name)?.cases
}

/// Whether the job ends before any thread in use comes free, when it takes `times` as long as it
/// usually does: beside both the jobs that run and `beside`, one that starts in this wave.
/// Where nothing runs, no thread will come free, so a wait would never end. Nobody knows how long
/// the recipes go on, so beside them no job starts on fewer threads than it waits for, which is
/// when it takes more than its usual time.
pub(super) fn ends_first(
    batch: &Batch,
    (id, beside): (&JobId, Option<&JobId>),
    times: u32,
    active: &std::cell::OnceCell<Duration>,
) -> bool {
    let active = *active.get_or_init(|| window(batch));
    if times > 1 && batch.recipes.cooking() {
        return false;
    }
    if beside.is_none() && active == Duration::MAX {
        return true;
    }
    let wall = |job: &JobId| wall(&batch.times, job);
    wall(id).is_some_and(|time| {
        let lead = beside.map_or(Some(Duration::MAX), wall);
        fits(time.saturating_mul(times), lead.as_ref(), active)
    })
}

/// Whether the suite `id` may start before an earlier one that waits for its slots: only while
/// another suite, such as `beside`, the first that starts in this wave, holds them for longer than
/// `id` runs. Test cases end soon, so a suite that waits for them alone lets none pass.
pub(super) fn passes(
    batch: &Batch,
    (id, beside): (&JobId, Option<&JobId>),
    active: &std::cell::OnceCell<Duration>,
) -> bool {
    let held = beside.is_some() || batch.active.values().any(|run| holds(batch, run));
    held && ends_first(batch, (id, beside), 1, active)
}

/// Whether the worker whose run is `run` holds threads itself, as each suite does.
fn holds(batch: &Batch, run: &RunId) -> bool {
    batch.suites.slots(run.as_str()) > 0
}

/// How long the run's targets and its recipes still hold their threads. A Rust target holds none
/// itself, so it has no work left here. One of `by_test` counts from the beginning, because its tests
/// take each thread that the others leave.
pub(super) fn held(batch: &Batch, by_test: impl Fn(&JobId) -> bool) -> Vec<Held> {
    let left = |id: &JobId| {
        let state = batch.graph.state(id);
        matches!(state, Some(State::Ready | State::Submitted))
    };
    let tests = batch.graph.nodes().filter(|id| by_test(id) && left(id));
    let tests = tests.map(|id| {
        let ran = batch.spans.get(id).map(|span| span.start.elapsed());
        let left = tests_left(&batch.times, id, ran.unwrap_or_default());
        Held {
            left,
            by_test: true,
        }
    });
    let suites = batch.active.iter().filter(|(id, _)| !by_test(id));
    let suites = suites.map(|(id, run)| {
        let threads = batch.suites.slots(run.as_str());
        let left = match threads {
            0 => Some(Duration::ZERO),
            _ => rest(&batch.times, id, (threads, batch.spans[id].start.elapsed())),
        };
        Held {
            left,
            by_test: false,
        }
    });
    let recipes = batch.recipes.cooking().then_some(Held {
        left: None,
        by_test: false,
    });
    suites.chain(tests).chain(recipes).collect()
}

/// How long a running job still takes when it takes its usual time, and `None` when nobody knows
/// that.
fn left(batch: &Batch, id: &JobId) -> Option<Duration> {
    Some(wall(&batch.times, id)?.saturating_sub(batch.spans[id].start.elapsed()))
}

/// The work that a job still has which `ran` for so long on so many threads. One that takes longer
/// than usual still counts with a tenth of that, because nobody saw its end.
fn rest(
    times: &BTreeMap<String, Dispatch>,
    id: &JobId,
    (threads, ran): (u32, Duration),
) -> Option<Duration> {
    let still = |usual| still(usual, ran);
    match id {
        JobId::Target(_) => Some(still(wall(times, id)?).saturating_mul(threads)),
        // The times of its tests added up are its work on all of its threads.
        JobId::Part { .. } => work(times, id).map(still),
    }
}

/// What is left of `usual` after `ran`.
fn still(usual: Duration, ran: Duration) -> Duration {
    usual.saturating_sub(ran).max(usual / 10)
}

/// The work that the tests of a job still have when it `ran` for so long. How long the job itself
/// takes says little here, because its tests wait for threads that others hold.
fn tests_left(times: &BTreeMap<String, Dispatch>, id: &JobId, ran: Duration) -> Option<Duration> {
    let tests = match id {
        JobId::Target(name) => times.get(name)?.tests,
        JobId::Part { .. } => None,
    };
    tests.or_else(|| work(times, id)).map(|all| still(all, ran))
}

/// The earliest expected release among the suites already running. Jobs chosen
/// in this wave are longest first, so a shorter one can finish alongside them.
/// An unknown or overdue active job may release its threads immediately.
fn window(batch: &Batch) -> Duration {
    let running = batch.active.iter().filter(|(_, run)| holds(batch, run));
    running
        .map(|(id, _)| left(batch, id).unwrap_or_default())
        .min()
        .unwrap_or(Duration::MAX)
}

/// If the first chosen job has no measurement,
/// it could finish immediately, just like a running job with no history.
fn fits(duration: Duration, lead: Option<&Duration>, active: Duration) -> bool {
    !duration.is_zero() && lead.is_some_and(|time| duration <= active.min(*time))
}

/// The numbers are those of a real run: a part of 153 s in a target that usually takes 289 s, and one
/// whose tests take 358 s, but many at once.
#[test]
fn a_running_part_counts_with_what_is_left_of_its_own_time() {
    let seconds = Duration::from_secs;
    let parts = [("helpers", 153), ("wide", 358)];
    let hint = Dispatch {
        wall: seconds(289),
        work: seconds(500),
        tests: Some(seconds(500)),
        parts: parts
            .map(|(name, time)| (name.into(), seconds(time)))
            .into(),
        cases: None,
    };
    let times = [("tools".to_owned(), hint)].into();
    let part = |name: &str| JobId::Part {
        parent: "tools".into(),
        name: name.into(),
    };
    let (whole, helpers, wide) = (JobId::Target("tools".into()), part("helpers"), part("wide"));
    let of = |id: &JobId| (work(&times, id), wall(&times, id));
    assert_eq!(of(&whole), (Some(seconds(500)), Some(seconds(289))));
    assert_eq!(of(&helpers), (Some(seconds(153)), Some(seconds(153))));
    assert_eq!(of(&wide), (Some(seconds(358)), Some(seconds(289))));
    assert_eq!(of(&part("new")), (None, None), "it never ran");

    let rest = |id: &JobId, ran| rest(&times, id, (3, ran));
    assert_eq!(rest(&whole, seconds(115)), Some(seconds(3 * 174)));
    assert_eq!(rest(&helpers, seconds(115)), Some(seconds(38)));
    assert_eq!(rest(&wide, seconds(8)), Some(seconds(350)));
    let overdue = rest(&helpers, seconds(200));
    assert_eq!(
        overdue,
        Some(Duration::from_millis(15_300)),
        "and never nothing"
    );
    assert_eq!(rest(&part("new"), seconds(1)), None);
}

#[test]
fn only_a_part_whose_tool_reports_tests_takes_more_than_they_do() {
    let command = |junit| RunKind::Command {
        argv: vec!["true".into()],
        junit,
        parallel: None,
    };
    let part = JobId::Part {
        parent: "tools".into(),
        name: "helpers".into(),
    };
    assert!(takes_more(&part, &command(true)));
    assert!(!takes_more(&part, &command(false)));
    assert!(!takes_more(&JobId::Target("tools".into()), &command(true)));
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
