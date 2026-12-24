//! Which ready targets start first and how much CPU to give service clients. The one that takes
//! longest goes first, because a long test that starts last keeps the whole run waiting for it alone.

use super::{Batch, Driver};
use fastgate_analytics::timings::{self, Dispatch};
use fastgate_base::RunId;
use fastgate_run::session::graph::{Graph, State};
use fastgate_workspace::config::{JobId, Loaded};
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

/// Parts have only their parent's aggregate measurements. Never attribute
/// that CPU to one of several independent clients.
pub(super) fn service_share(
    loaded: &Loaded,
    times: &BTreeMap<String, Dispatch>,
    id: &JobId,
) -> Option<NonZeroU32> {
    let JobId::Target(name) = id else { return None };
    let share = times.get(name)?.cpu_share?;
    // Any runner's database, a pytest controller's included, is a service beside the target, and
    // so are the servers of its resources.
    let run = &loaded.config.runs[name];
    let services = run.database.is_some() || !run.resources.is_empty();
    let containers = || {
        loaded
            .project
            .target
            .get(name)
            .is_some_and(|def| !def.value.container_images.is_empty())
    };
    (services || containers()).then_some(share)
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

/// The earliest expected release among the suites already running. Jobs chosen
/// in this wave are longest first, so a shorter one can finish alongside them.
/// An unknown or overdue active job may release its threads immediately.
fn window(batch: &Batch) -> Duration {
    let now = std::time::Instant::now();
    batch
        .active
        .keys()
        .filter(|id| batch.shares.get(*id).and_then(super::TargetShare::held) > Some(0))
        .map(|id| {
            let Some(time) = batch.times.get(id.names().0) else {
                return Duration::ZERO;
            };
            time.wall
                .saturating_sub(now.saturating_duration_since(batch.spans[id].start))
        })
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

#[test]
fn service_share_needs_a_service_and_a_measurement_of_that_leaf() {
    use fastgate_workspace::config::{
        load,
        load::{Find, LoadOptions},
        migrate,
    };
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fastgate.toml");
    migrate::write_test_project(&file, SERVICES).unwrap();
    let resource = root.path().join(".fastgate/resources/server.yaml");
    std::fs::create_dir_all(resource.parent().unwrap()).unwrap();
    std::fs::write(resource, "inputs: []\nstart:\n- run: ['true']\nstop: []\n").unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file))).unwrap();
    let cpu_share = NonZeroU32::new(2);
    let hint = || Dispatch {
        wall: Duration::from_secs(5),
        cpu_share,
        cases: None,
    };
    let mut times = BTreeMap::new();
    for name in ["db", "external", "py", "served", "plain"] {
        let id = JobId::Target(name.into());
        assert_eq!(service_share(&loaded, &times, &id), None);
        times.insert(name.into(), hint());
        assert_eq!(
            service_share(&loaded, &times, &id),
            if name == "plain" { None } else { cpu_share }
        );
    }
    let part = JobId::Part {
        parent: "external".into(),
        name: "db".into(),
    };
    assert_eq!(service_share(&loaded, &times, &part), None);
}

#[cfg(test)]
const SERVICES: &str = r#"
[boundary.fixture]
paths = ["**"]
[target.db]
boundary = "fixture"
runner = "rust"
database = "d"
lib = true
[target.py]
boundary = "fixture"
runner = "pytest"
database = "d"
worker-urls-env = "URLS"
parallel = true
split = false
[target.external]
boundary = "fixture"
runner = "command"
command = ["true"]
container-images = ["cache:1"]
[target.served]
boundary = "fixture"
runner = "command"
command = ["true"]
resources = ["server"]
[target.plain]
boundary = "fixture"
runner = "command"
command = ["true"]
[database.d]
image = "postgres:19.0-alpine"
schemas = ["test_d"]
inputs = ["m.sql"]
build-template = ["sh", "build.sh"]
env = { APP_URL = "{url}" }
"#;
