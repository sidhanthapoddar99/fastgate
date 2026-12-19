//! Dispatch the ready graph using the enclosing lease's CPU width.

mod charge;
mod order;
mod prepare;
mod report;
mod reused;

use super::super::builds;
use super::share::{ShareMove, TargetShare};
use super::{
    Channel, Command, Driver, Failed, Failure, ObservedExit, ObservedRun, Recipe, Retired,
    TargetJob, WorkerPlan, capture_fault, code, fault, output_fault, reports,
};
use crate::frame::LogDirectory;
use crate::frame::worker::BuildFolder;
use fastgate_base::RunId;
use fastgate_diag::Diagnostic;
use fastgate_exec::process::capture::locks;
use fastgate_lang_rust::builds::group::{BuildPool, together};
use fastgate_run::session::{
    StopReason,
    graph::{Completion, Graph, Observation, State},
};
use fastgate_workspace::config::{JobId, RunKind};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

enum Settled {
    Judged(Box<reports::Packet>),
    NotRun(String),
    Expired(String),
    Stopped(String),
    Unjudged(Failure),
}

impl Settled {
    fn completion(&self) -> Completion {
        match self {
            Self::Judged(packet) if packet.exit == 0 => Completion::Passed,
            Self::Judged(packet) if packet.filter_missed() => Completion::Filtered,
            Self::Judged(packet)
                if packet.exit == 3
                    && packet.worker.document["diagnostics"]
                        .as_array()
                        .is_some_and(|rows| {
                            rows.iter()
                                .any(|row| row["code"] == fastgate_diag::codes::run::STEP_FAILED.id)
                        }) =>
            {
                Completion::Blocked
            }
            Self::Judged(packet) => match &packet.worker.evidence {
                Some(evidence) if packet.exit == 1 => {
                    Completion::Failed(evidence.reason.unwrap_or_else(|| {
                        if packet.worker.document["cases"]["failed"]
                            .as_u64()
                            .is_some_and(|n| n > 0)
                        {
                            StopReason::CaseFailure
                        } else {
                            StopReason::BuildFailure
                        }
                    }))
                }
                _ => Completion::Unjudged,
            },
            Self::Unjudged(_) => Completion::Unjudged,
            Self::NotRun(_) | Self::Expired(_) => Completion::NotRun,
            Self::Stopped(_) => Completion::Stopped,
        }
    }
}

const MAX_TRACE_STAGES: usize = 16_384;

struct JobSpan {
    probe: Option<locks::Probe>,
    start: Instant,
    end: Option<Instant>,
    reason: &'static str,
}

struct Batch {
    /// Current funded width. Only the dispatch thread changes it.
    width: u32,
    peak_width: u32,
    capacity_changed: bool,
    graph: Graph<RunId>,
    steps: Vec<Value>,
    prepared: Option<fastgate_run::session::Prepared>,
    /// The threads the shared steps hold while they run. Only the leaves that need no step start
    /// until they end.
    preparing: Option<u32>,
    /// The shared steps run with no leaf beside them.
    steps_alone: bool,
    /// The shared steps ended and no leaf that needs them has started yet, so those that start
    /// next waited for the run's setup.
    after_steps: bool,
    /// The leaves whose workers run.
    active: BTreeMap<JobId, RunId>,
    /// Every started leaf's share of the width, which goes back only once it is shown retired.
    shares: BTreeMap<JobId, TargetShare>,
    /// Every leaf still ready after reuse has an entry, including those that join no pool.
    build_pools: BTreeMap<JobId, Option<BuildPool>>,
    /// The members started together that fund their group's one build, until all are retired.
    pools: super::build_width::Pools,
    /// The output folders whose builds the targets that write them fund.
    folders: super::folders::Folders,
    /// The threads no target holds, for its Rust targets.
    spare: super::spare::Spare,
    /// The lock that lets finished Rust targets stay to lend their slots, held while no leaf that
    /// could start waits for threads.
    lending: Option<fastgate_lang_rust::runner::Lending>,
    results: BTreeMap<JobId, Settled>,
    report_bytes: usize,
    timing_bytes: usize,
    trace_stages: usize,
    spans: BTreeMap<JobId, JobSpan>,
    interrupted: bool,
    /// The targets the run's reuse decision drew for a verification sample, whose workers run
    /// them fresh to compare with their matching passes.
    sampled: BTreeSet<String>,
    /// Pre-run `cargo metadata` answers captured by the coordinator for ready targets that run in
    /// workers.
    shared_metadata: Option<crate::frame::worker::SharedMetadataRef>,
    /// Starting snapshot digest of each target the coordinator snapshotted before any worker ran.
    snapshots: BTreeMap<String, String>,
    /// Where every worker's Cargo builds go.
    builds: BuildFolder,
    /// What the run warns about its RAM build folder.
    warnings: Vec<Diagnostic>,
    /// Unix `(secs, nanos)` captured right before the coordinator took starting snapshots.
    started_at: Option<(i64, i64)>,
    /// Median full-run duration by selected target.
    times: BTreeMap<String, fastgate_analytics::timings::Dispatch>,
}

fn borrows_slots(kind: &RunKind) -> bool {
    matches!(kind, RunKind::Rust(_))
}

enum WorkerEvent {
    Capacity,
    Command(JobId, locks::Probe),
    CaseFailed(JobId, RunId),
    /// A leaf's result, and why its processes could not be shown retired when they could not.
    Finished(JobId, RunId, Settled, Option<String>),
    /// The shared steps ended.
    Prepared(Box<prepare::Done>),
}

impl Driver<'_, '_> {
    pub(super) fn parallel(&self, graph: Graph<RunId>) -> Result<super::Outcome, Failure> {
        let dir = super::super::super::run_dir(self.home, self.work.project, self.work.run_id)?;
        let logs = LogDirectory::Invocation(dir.identity());
        let started_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| Some((d.as_secs().try_into().ok()?, i64::from(d.subsec_nanos()))));
        let mut batch = Batch {
            width: self.width,
            peak_width: self.width,
            capacity_changed: true,
            graph,
            steps: Vec::new(),
            prepared: None,
            preparing: None,
            steps_alone: false,
            after_steps: false,
            active: BTreeMap::new(),
            shares: BTreeMap::new(),
            build_pools: BTreeMap::new(),
            pools: Default::default(),
            folders: super::folders::Folders::new(dir.clone()),
            spare: super::spare::Spare::new(dir.clone()),
            lending: None,
            results: BTreeMap::new(),
            report_bytes: 0,
            timing_bytes: 0,
            trace_stages: 0,
            spans: BTreeMap::new(),
            interrupted: false,
            sampled: BTreeSet::new(),
            shared_metadata: None,
            snapshots: BTreeMap::new(),
            builds: BuildFolder::Disk("no workload started".into()),
            warnings: Vec::new(),
            started_at,
            times: BTreeMap::new(),
        };
        self.settle_reused(&mut batch, &dir)?;
        let steps = self.shared_steps(&batch)?;
        batch.times = self.times(&batch.graph);
        if !batch.times.is_empty() {
            batch
                .graph
                .longest_first(|id| batch.times.get(id.names().0).map(|hint| hint.wall));
        }
        let config = &self.work.loaded.config;
        if batch
            .graph
            .nodes()
            .any(|id| borrows_slots(&config.runs[id.run_name()].kind))
        {
            batch.lending = fastgate_lang_rust::runner::Lending::make(&dir);
        }
        let (folder, claimed) = self.place_builds(&mut batch);
        batch.builds = folder;
        let driven = self.drive(&mut batch, logs, steps, &dir);
        // Remove the coordinator's shared metadata file as soon as all workers have finished so
        // no keyed environment hashes remain in the run's log folder.
        if let Some(meta_ref) = batch.shared_metadata.take() {
            let _ = std::fs::remove_file(dir.path().join(&meta_ref.file));
        }
        driven?;
        self.take_back_moved(&mut batch, &dir);
        if !batch.interrupted
            && let Some(cache) = &claimed
            && let Some(passed) = batch.built_in_ram()
        {
            batch.warnings.extend(builds::settle(cache, passed));
        }
        report::render_selection(self, &dir, batch)
    }

    /// Place the builds left after reuse.
    fn place_builds(&self, batch: &mut Batch) -> builds::Placed {
        let left = self.pool_ready(batch);
        let (home, plan) = (self.home.root(), self.ctx.run_worker.as_ref());
        let checkout = (self.work.loaded, self.work.checkout);
        builds::place(self.lease, plan, home, checkout, &left)
    }

    /// Gives every ready leaf its build pool and returns their targets. Group membership depends
    /// on the full selection, but only leaves still ready need a pool, and it stays the same while
    /// they wait, until the shared steps end.
    fn pool_ready(&self, batch: &mut Batch) -> Vec<String> {
        let config = &self.work.loaded.config;
        let groups = together(config, self.work.selection);
        let prepared = batch.prepared.as_ref().is_some_and(|p| p.failed.is_none());
        let mut left = Vec::new();
        for id in batch.graph.nodes() {
            if batch.graph.state(id) == Some(State::Ready) {
                let (target, part) = id.names();
                let pool =
                    crate::frame::worker::build_pool(config, &groups, target, part, prepared);
                batch.build_pools.insert(id.clone(), pool);
                left.push(target.to_owned());
            }
        }
        left
    }

    fn drive(
        &self,
        batch: &mut Batch,
        logs: LogDirectory,
        steps: Option<prepare::Steps<'_>>,
        dir: &fastgate_base::fs::claimed::Claimed,
    ) -> Result<(), Failure> {
        let mut next_sample = Instant::now() + locks::INTERVAL;
        let abort = AtomicBool::new(false);
        thread::scope(|scope| {
            let (send, receive) = mpsc::channel();
            let mut charge = charge::Charge::new(self, batch, send.clone());
            let result = (|| {
                if let Some(steps) = steps {
                    batch.steps_alone = steps.alone;
                    let width = self.steps_width(batch);
                    let (send, builds, abort) = (send.clone(), batch.builds.clone(), &abort);
                    thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            // A panic still ends the steps with a fault, which stops the run and its
                            // workers: whether the steps' processes retired is not known.
                            let done =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    self.run_steps(steps, width, &builds, (dir, abort))
                                }))
                                .unwrap_or_else(|_| {
                                    Err(fault("the shared steps' supervisor panicked"))
                                });
                            let _ = send.send(WorkerEvent::Prepared(Box::new(done)));
                        })
                        .map_err(output_fault)?;
                    batch.preparing = Some(width);
                }
                loop {
                    for event in receive.try_iter() {
                        self.observe(batch, event)?;
                    }
                    batch.release_folders()?;
                    let interrupted = self.interrupt.requested();
                    if !interrupted
                        && self
                            .stop
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .is_none()
                    {
                        charge.update(self, batch)?;
                        self.start_ready(batch, logs, |id, job| {
                            let send = send.clone();
                            let abort = &abort;
                            thread::Builder::new()
                                .spawn_scoped(scope, move || {
                                    let unretired = std::cell::Cell::new(None);
                                    let result = std::panic::catch_unwind(
                                        std::panic::AssertUnwindSafe(|| {
                                            self.run_leaf(&id, &job, &send, abort, &unretired)
                                        }),
                                    )
                                    .unwrap_or_else(|_| {
                                        unretired.set(Some("a local supervisor panicked".into()));
                                        Err(fault("a local supervisor panicked"))
                                    });
                                    let result = result.unwrap_or_else(Settled::Unjudged);
                                    let _ = send.send(WorkerEvent::Finished(
                                        id,
                                        job.run,
                                        result,
                                        unretired.take(),
                                    ));
                                })
                                .map_err(output_fault)?;
                            Ok(())
                        })?;
                    }
                    self.lend_spare(batch);
                    // A leaf that could start but did not fit takes the width of the finished
                    // targets that stay only to lend their slots.
                    let waiting = self.waiting(batch);
                    if let Some(lending) = &mut batch.lending {
                        lending.set(waiting);
                    }
                    if Instant::now() >= next_sample {
                        let probes = batch.active.keys().filter_map(|id| {
                            Some((id.names().0, batch.spans.get(id)?.probe.as_ref()?))
                        });
                        locks::sample(&self.capture, probes);
                        next_sample = Instant::now() + locks::INTERVAL;
                    }
                    if batch.active.is_empty() && batch.preparing.is_none() {
                        batch.interrupted = interrupted;
                        return Ok(());
                    }
                    match receive.recv_timeout(Duration::from_millis(50)) {
                        Ok(event) => self.observe(batch, event)?,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            fastgate_base::trace::record_poll_wakeup();
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {}
                    }
                }
            })();
            if result.is_err() {
                abort.store(true, Ordering::Release);
            }
            result
        })
    }

    fn start_ready(
        &self,
        batch: &mut Batch,
        logs: LogDirectory,
        mut launch: impl FnMut(JobId, TargetJob) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let ready = self.widths(batch);
        let pools =
            super::build_width::pools(&ready, |id| match batch.build_pools[id].as_ref()? {
                BuildPool::Group(group) => Some(*group),
                BuildPool::Folder(_) => None,
            });
        let runs: BTreeMap<JobId, RunId> = ready
            .keys()
            .map(|id| (id.clone(), RunId::generate()))
            .collect();
        // Every leaf joins its output folder's ledger before any of them starts, so the first build
        // already counts the threads of those that wait for it.
        for (id, threads) in &ready {
            if let Some(BuildPool::Folder(key)) = &batch.build_pools[id] {
                batch.folders.join(id, key, runs[id].as_str(), *threads);
            }
        }
        // All pending leaves compete in the first plan, and those that need the shared steps in
        // the first plan after them. Later waves waited for width or for the single supervisor on
        // a host without parallel retirement.
        let config = &self.work.loaded.config;
        let first = batch.spans.is_empty();
        let after_steps = std::mem::take(&mut batch.after_steps);
        batch.after_steps = after_steps && !ready.keys().any(|id| prepare::needs_steps(config, id));
        let parallel = self.parallel_for(batch);
        let reason = |id: &JobId| {
            if first || after_steps && prepare::needs_steps(config, id) {
                "setup"
            } else if parallel {
                "threads"
            } else {
                "serial"
            }
        };
        let result = batch.graph.submit_ready_where(
            |id| ready.contains_key(id),
            |id| {
                let threads = ready[id];
                let (target, part) = id.names();
                let mut logs = logs;
                if matches!(id, JobId::Target(_))
                    && !self.work.loaded.config.runs[target].needs.is_empty()
                    && let LogDirectory::Invocation(identity) = logs
                {
                    logs = LogDirectory::GraphJob(identity);
                }
                let coordinator_snapshot = batch.snapshots.get(id.run_name()).cloned();
                // Every worker learns that some target may store a pass, so a builder that stores
                // none itself still names its compiler.
                let started_at = batch.started_at.filter(|_| !batch.snapshots.is_empty());
                let job = TargetJob {
                    prepared: batch
                        .prepared
                        .as_ref()
                        .filter(|_| prepare::needs_steps(&self.work.loaded.config, id))
                        .cloned(),
                    selection: self.work.selection.to_vec(),
                    databases: self
                        .ctx
                        .run_worker
                        .as_ref()
                        .and_then(|plan| plan.databases())
                        .cloned(),
                    target: target.into(),
                    part: part.map(str::to_owned),
                    registration: self.lease.registration(),
                    coordinator: crate::frame::worker::Coordinator::current(RunId::new(
                        self.work.run_id,
                    )?)?,
                    run: runs[id].clone(),
                    threads,
                    build_threads: super::build_width::build_threads(&pools, id)
                        .or_else(|| batch.folders.build_threads(id)),
                    builds: batch.builds.clone(),
                    logs,
                    sample: part.is_none() && batch.sampled.contains(target),
                    shared_metadata: (part.is_none()
                        && self.work.loaded.config.runs[target].needs.is_empty())
                    .then(|| batch.shared_metadata.clone())
                    .flatten(),
                    coordinator_snapshot,
                    started_at,
                };
                let run = job.run.clone();
                let funded = share(TargetShare::Ready, ShareMove::Fund(threads))?;
                batch.shares.insert(id.clone(), funded.clone());
                let launched = launch(id.clone(), job);
                let step = match launched {
                    Ok(()) => ShareMove::Start,
                    Err(_) => {
                        // Nothing ran on its width, which goes back now, so no build may count it.
                        batch.folders.leave_now(id).map_err(fault)?;
                        batch.folders.returned(id);
                        ShareMove::Unlaunched
                    }
                };
                batch.shares.insert(id.clone(), share(funded, step)?);
                launched?;
                batch.active.insert(id.clone(), run.clone());
                batch.spans.insert(
                    id.clone(),
                    JobSpan {
                        probe: Default::default(),
                        start: Instant::now(),
                        end: None,
                        reason: reason(id),
                    },
                );
                Ok::<_, Failure>(run)
            },
        );
        if let Err((id, failure)) = result {
            batch
                .graph
                .reject_submission(&id)
                .map_err(|_| fault("the refused submission was not ready"))?;
            batch.results.insert(id, Settled::Unjudged(failure));
            return Err(fault("the local target queue could not start a supervisor"));
        }
        batch.pools.open(pools);
        Ok(())
    }

    /// Lends the spare threads to the Rust targets that run, once no target waits to start. A gate
    /// lends no more slots than the cases its memory funds.
    fn lend_spare(&self, batch: &mut Batch) {
        let waits = |id| batch.graph.state(id) == Some(State::Ready);
        let can_borrow =
            |id: &JobId| borrows_slots(&self.work.loaded.config.runs[id.run_name()].kind);
        if batch.graph.nodes().any(waits) || !batch.active.keys().any(can_borrow) {
            return;
        }
        let memory = super::super::gate_memory(self.lease, &batch.builds);
        let cases = fastgate_lang_rust::jobs::cases(batch.width, memory);
        batch.spare.lend(cases, batch.shares.values());
    }

    /// Whether a ready leaf that may start now waits for threads: one that needs no step, or any
    /// once the shared steps ended.
    fn waiting(&self, batch: &Batch) -> bool {
        let config = &self.work.loaded.config;
        batch.graph.nodes().any(|id| {
            batch.graph.state(id) == Some(State::Ready)
                && !prepare::waits_for_steps(config, batch, id)
        })
    }

    fn parallel_for(&self, batch: &Batch) -> bool {
        self.parallel && !batch.prepared.as_ref().is_some_and(|p| p.serial())
    }

    fn widths(&self, batch: &Batch) -> BTreeMap<JobId, u32> {
        let config = &self.work.loaded.config;
        // While the shared steps run, only the leaves that need none may start.
        let mut ready = batch
            .graph
            .nodes()
            .filter(|id| batch.graph.state(id) == Some(State::Ready))
            .filter(|id| !prepare::waits_for_steps(config, batch, id))
            .peekable();
        if ready.peek().is_none() {
            return BTreeMap::new();
        }
        let active = batch.held();
        let window = std::cell::OnceCell::new();
        let backfill = |id: &JobId, first: Option<&JobId>| {
            !matches!(
                self.work.loaded.config.runs[id.run_name()].kind,
                RunKind::Rust(_)
            ) && order::backfill(batch, id, first, &window)
        };
        let ready = ready.map(|id| {
            let name = id.run_name();
            let kind = &self.work.loaded.config.runs[name].kind;
            (
                id.clone(),
                kind,
                order::service_share(self.work.loaded, &batch.times, id),
            )
        });
        let folder = |id: &JobId| match &batch.build_pools[id] {
            Some(BuildPool::Folder(key)) => Some(key),
            _ => None,
        };
        // A leaf's output folder funds its builds when another leaf of the folder starts with it
        // or still holds threads in the run.
        let pooled = |id: &JobId, others: &[&JobId]| {
            folder(id).is_some_and(|key| {
                batch.folders.running(key) || others.iter().any(|other| folder(other) == Some(key))
            })
        };
        let parallel = self.parallel_for(batch);
        fastgate_run::width::split(batch.width, &active, parallel, ready, pooled, backfill)
    }

    fn observe(&self, batch: &mut Batch, event: WorkerEvent) -> Result<(), Failure> {
        match event {
            WorkerEvent::Capacity => batch.capacity_changed = true,
            WorkerEvent::Prepared(done) => {
                batch.preparing = None;
                let (prepared, reports) = (*done)?;
                batch.steps.extend(reports);
                batch.prepared = Some(prepared);
                batch.after_steps = true;
                // A leaf after the steps pools its builds by its output folder.
                self.pool_ready(batch);
            }
            WorkerEvent::Command(id, probe) => {
                if let Some(span) = batch.spans.get_mut(&id) {
                    span.probe = Some(probe);
                }
            }
            WorkerEvent::CaseFailed(id, run) => {
                if batch.graph.stopped().is_none() {
                    batch
                        .graph
                        .observe(&id, run, Observation::CaseFailed)
                        .map_err(|_| fault("the failure did not name an active worker"))?;
                }
            }
            WorkerEvent::Finished(id, run, result, unretired) => {
                let mut result = batch.retain_report(result);
                if batch.active.remove(&id).as_ref() != Some(&run) {
                    return Err(fault("the report did not name an active worker"));
                }
                batch.settle_share(&id, unretired)?;
                let completion = result.completion();
                let stopped = batch
                    .graph
                    .observe(&id, run.clone(), Observation::Finished(completion))
                    .map_err(|_| fault("the result did not name an active worker"))?;
                if stopped.is_some() {
                    self.trigger(&run);
                }
                if let Some(span) = batch.spans.get_mut(&id) {
                    span.end = Some(Instant::now());
                    if let Some(lock) = span.probe.take().and_then(locks::Probe::into_report)
                        && let Settled::Judged(packet) = &mut result
                        && packet.has_target()
                    {
                        packet.worker.document["targets"][0]["file_lock"] = lock;
                    }
                    if let Settled::Judged(packet) = &mut result
                        && packet.worker.document["targets"][0]["in_run_queue_ms"].is_u64()
                    {
                        packet.worker.document["targets"][0]["in_run_queue_reason"] =
                            span.reason.into();
                    }
                }
                batch.results.insert(id, result);
            }
        }
        Ok(())
    }

    fn run_leaf(
        &self,
        id: &JobId,
        job: &TargetJob,
        send: &mpsc::Sender<WorkerEvent>,
        abort: &AtomicBool,
        unretired: &std::cell::Cell<Option<String>>,
    ) -> Result<Settled, Failure> {
        let recipe = *self.recipe.get_or_init(|| {
            Recipe::new(self.work.loaded, self.limits, &self.work.picked.rust_scopes)
        });
        let report = recipe
            .bind(job)
            .and_then(|recipe| recipe.report(c"fastgate-job-report"))
            .map_err(output_fault)?
            .into_file();
        let publish = |seen| self.publish(&job.run, seen);
        let fail = || {
            if self.work.fail_fast && self.trigger(&job.run) {
                let _ = send.send(WorkerEvent::CaseFailed(id.clone(), job.run.clone()));
            }
        };
        let mut channel = Channel::local(
            fastgate_link::Link::host(),
            job.run.as_str(),
            vec![job.target.clone()],
            job.part.clone(),
            publish,
            fail,
        )
        .map_err(output_fault)?;
        let words = self
            .work
            .worker_args(
                &WorkerPlan::Target(Box::new(job.clone())),
                Some(channel.address()),
            )
            .map_err(output_fault)?;
        let mut command = Command::new(&words[0]);
        command.args(&words[1..]);
        let check = self.lease.work_check();
        let check = |phase, deadline, authorize: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
            check(phase, deadline, &mut || {
                let stop = self
                    .stop
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if self.interrupt.requested()
                    || abort.load(Ordering::Acquire)
                    || stop.as_ref().is_some_and(|trigger| trigger != &job.run)
                {
                    return Err(Diagnostic::error(
                        &code::CANCELLED,
                        "the worker was stopped before starting",
                    )
                    .into());
                }
                authorize()
            })
        };
        let mut birth = None;
        let mut verified_exec = false;
        fastgate_base::trace::record_worker_process();
        let mut observe = |pid| {
            if let Some(pid) = pid {
                verified_exec = true;
                if birth.is_none() {
                    birth = fastgate_link::birth_of(pid);
                    if let Some(tick) = birth
                        && matches!(
                            self.work.loaded.config.runs[id.run_name()].kind,
                            RunKind::Command { .. }
                        )
                        && let Some(probe) = locks::Probe::new(&self.capture, pid, tick)
                    {
                        let _ = send.send(WorkerEvent::Command(id.clone(), probe));
                    }
                }
                if let Some(tick) = birth {
                    channel.read(pid, tick);
                }
            }
            // An interrupt stops the running workers too, so the run settles them as stopped.
            abort.load(Ordering::Acquire) || self.stop_for(&job.run) || self.interrupt.requested()
        };
        let out = report.try_clone().map_err(output_fault)?;
        let limit = self.work.loaded.config.runs[job.part.as_ref().unwrap_or(&job.target)].timeout;
        let run =
            self.capture
                .run_redirected_observed(&command, limit, Some(out), &check, &mut observe);
        unretired.set(strand_reason(&run));
        match run.exit {
            Ok(ObservedExit::Exited(Some(exit))) => self
                .packet(job, report, u8::try_from(exit).map_err(output_fault)?)
                .map(|packet| Settled::Judged(Box::new(packet))),
            Ok(ObservedExit::Exited(None)) if self.stop_for(&job.run) => {
                Ok(Settled::Stopped(self.stopped_by()))
            }
            Ok(ObservedExit::Stopped) if verified_exec => Ok(Settled::Stopped(self.stopped_by())),
            Ok(ObservedExit::Stopped) => Ok(Settled::NotRun(self.stopped_by())),
            Err(Failed::Refused(diag)) if diag.code.id == code::CANCELLED.id => {
                Ok(Settled::NotRun(diag.cause))
            }
            Err(Failed::Timeout(_)) => {
                Ok(Settled::Expired("the worker start deadline expired".into()))
            }
            Err(error) => Err(capture_fault(error)),
            Ok(ObservedExit::Exited(None)) => Err(fault("the worker supplied no observed exit")),
        }
    }
}

/// Why a leaf's capture left its tree not shown retired, when it did: only an incomplete capture
/// that returned before its retirement proof. One that failed after the proof, on an unread
/// stream or bytes that are not text, returns its width as usual.
fn strand_reason(run: &ObservedRun) -> Option<String> {
    match (&run.exit, run.retired) {
        (Err(Failed::Incomplete(why)), Retired::Unproved) => Some(why.clone()),
        _ => None,
    }
}

/// The share after `step`, or a fault when the share does not allow it.
fn share(from: TargetShare, step: ShareMove) -> Result<TargetShare, Failure> {
    from.advance(step)
        .map_err(|illegal| fault(illegal.to_string()))
}

impl Batch {
    /// The threads no target may start on: those that targets hold, and those on which a case still
    /// runs though the worker that held them was killed.
    fn held(&self) -> Vec<u32> {
        let orphaned = Some(self.spare.orphaned()).filter(|threads| *threads > 0);
        let held = self.shares.values().filter_map(TargetShare::held);
        held.chain(orphaned).chain(self.preparing).collect()
    }

    /// Moves a finished leaf's share to exited, then returns its width when its processes are
    /// shown retired, or keeps it stranded when they are not. A retired member of a group's pool
    /// keeps its width until every member of its pool is retired, then the whole pool's goes back;
    /// one whose output folder funds builds keeps it until its folder's builds can no longer count
    /// it.
    fn settle_share(&mut self, id: &JobId, unretired: Option<String>) -> Result<(), Failure> {
        let started = self
            .shares
            .remove(id)
            .ok_or_else(|| fault("the report named a leaf that holds no share"))?;
        let exited = share(started, ShareMove::Exit)?;
        let settled = match unretired {
            Some(why) => {
                // Its processes may still run, so no build may count its width.
                self.folders.leave_now(id).map_err(fault)?;
                share(exited, ShareMove::Strand(why))?
            }
            None if self.pools.holds(id) || self.folders.holds(id) => {
                share(share(exited, ShareMove::Retire)?, ShareMove::Pool)?
            }
            None => share(share(exited, ShareMove::Retire)?, ShareMove::Return)?,
        };
        self.shares.insert(id.clone(), settled);
        for member in self.pools.drain(id, &self.shares) {
            if let Some(pooled) = self.shares.remove(&member) {
                self.shares
                    .insert(member, share(pooled, ShareMove::Return)?);
            }
        }
        self.release_folders()
    }

    /// Returns the width of each retired target whose output folder's builds can no longer count
    /// it.
    fn release_folders(&mut self) -> Result<(), Failure> {
        for member in self.folders.release(&self.shares) {
            if let Some(pooled) = self.shares.remove(&member) {
                self.shares
                    .insert(member, share(pooled, ShareMove::Return)?);
            }
        }
        Ok(())
    }

    /// Whether the run passed, when a worker built in RAM.
    fn built_in_ram(&self) -> Option<bool> {
        let in_ram = |result: &Settled| match result {
            Settled::Judged(packet) => {
                packet.worker.document["targets"][0]["build_placement"] == "ram"
            }
            _ => false,
        };
        let passed = |result: &Settled| matches!(result.completion(), Completion::Passed);
        let mut results = self.results.values();
        results
            .any(in_ram)
            .then(|| self.results.values().all(passed))
    }

    /// Why a leaf kept its width, when one did.
    fn stranded(&self) -> Option<&str> {
        self.shares.values().find_map(TargetShare::stranded)
    }

    fn retain_report(&mut self, mut result: Settled) -> Settled {
        if let Settled::Judged(packet) = &mut result {
            self.make_report_room(packet);
            let Some(bytes) = self
                .report_bytes
                .checked_add(packet.bytes)
                .filter(|bytes| *bytes <= crate::frame::emit::JOB_REPORT_LIMIT)
            else {
                return Settled::Unjudged(fault(
                    "the selected jobs exceeded the combined report memory limit",
                ));
            };
            self.report_bytes = bytes;
            if let Some((_, bytes)) = &packet.timing {
                let total = self.timing_bytes.saturating_add(*bytes);
                if total <= crate::frame::emit::JOB_REPORT_LIMIT {
                    self.timing_bytes = total;
                } else if let Err(failure) = packet.omit_timings("combined timing limit") {
                    return Settled::Unjudged(failure);
                }
            }
            let total_stages = self
                .trace_stages
                .saturating_add(packet.worker.trace.stages.len());
            if total_stages <= MAX_TRACE_STAGES {
                self.trace_stages = total_stages;
            } else {
                packet.worker.trace.stages.clear();
                packet.worker.trace.omitted = true;
            }
            if let Some(steps) = packet.worker.document["steps"].as_array() {
                self.steps.extend(steps.iter().cloned());
            }
        }
        result
    }

    fn make_report_room(&mut self, packet: &mut reports::Packet) {
        let limit = crate::frame::emit::JOB_REPORT_LIMIT;
        if self.report_bytes.saturating_add(packet.bytes) <= limit {
            return;
        }
        packet.omit_failure_output();
        for prior in self.results.values_mut() {
            if self.report_bytes.saturating_add(packet.bytes) <= limit {
                break;
            }
            if let Settled::Judged(prior) = prior {
                self.report_bytes -= prior.omit_failure_output();
            }
        }
    }

    fn take(&mut self, id: &JobId) -> Result<Option<Settled>, Failure> {
        if let Some(result) = self.results.remove(id) {
            return Ok(Some(result));
        }
        match self.graph.state(id) {
            None => Ok(None),
            Some(State::NotRun(_)) => Ok(Some(Settled::NotRun(
                "not started, because another target could not run".into(),
            ))),
            Some(State::Ready) if self.interrupted => Ok(Some(Settled::NotRun(
                "not started, because the run was interrupted".into(),
            ))),
            Some(State::Ready) if let Some(why) = self.stranded() => {
                Ok(Some(Settled::NotRun(format!(
                    "a started target's processes could not be shown retired, so its width was \
                     kept: {why}"
                ))))
            }
            Some(_) => Err(fault(format!("there is no receipt for {id:?}"))),
        }
    }
}
