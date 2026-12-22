//! Dispatch the ready graph using the enclosing lease's CPU width.

mod charge;
mod launch;
mod order;
mod prepare;
mod report;
mod retry;
mod reused;
mod services;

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
use fastgate_run::machine::Allowance;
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
    services: fastgate_run::session::RunServices,
    /// Current funded width. Only the dispatch thread changes it.
    width: u32,
    peak_width: u32,
    capacity_changed: bool,
    graph: Graph<RunId>,
    steps: Vec<Value>,
    /// What the shared steps' worker said.
    steps_said: reports::Said,
    prepared: Option<fastgate_run::session::Prepared>,
    /// The threads the shared steps hold while they run. Only the leaves that need no step start
    /// until they end.
    preparing: Option<u32>,
    /// The shared steps ended and no leaf that needs them has started yet, so those that start
    /// next waited for the run's setup.
    after_steps: bool,
    /// The leaves whose workers run.
    active: BTreeMap<JobId, RunId>,
    /// Every started leaf's share of the width, which goes back only once it is shown retired.
    shares: BTreeMap<JobId, TargetShare>,
    /// The memory of the run's suites beside its Rust builds.
    suites: super::suites::Suites,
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
    /// How many workers the run started, one started again included, so each has a place of its own.
    started: u32,
    interrupted: bool,
    /// Workers proved to have executed when asked to stop. A submission
    /// alone cannot prove whether a worker reached exec before the interrupt.
    stopping: BTreeSet<JobId>,
    /// The targets the run's reuse decision drew for a verification sample, whose workers run
    /// them fresh to compare with their matching passes.
    sampled: BTreeSet<String>,
    /// Pre-run `cargo metadata` answers captured by the coordinator for ready targets that run in
    /// workers.
    shared_metadata: Option<fastgate_run::verdict_cache::SealedFile>,
    /// Pre-run `before`-snapshots and checkout look captured by the coordinator for wave-0 workers.
    before_handoff: Option<fastgate_run::verdict_cache::SealedFile>,
    /// Starting snapshot digest of each target the coordinator snapshotted before any worker ran.
    baseline: fastgate_run::verdict_cache::preparation::Revisions,
    snapshots: BTreeMap<String, String>,
    /// The folder stamps of each starting snapshot in `snapshots`, by target.
    start_folders: BTreeMap<String, BTreeMap<String, String>>,
    /// Where every worker's Cargo builds go.
    builds: BuildFolder,
    /// The memory that the run's builds and test processes share, once it is known.
    allowance: Option<Allowance>,
    /// What the run warns about its RAM build folder.
    warnings: Vec<Diagnostic>,
    /// Unix `(secs, nanos)` captured right before the coordinator took starting snapshots.
    started_at: Option<(i64, i64)>,
    /// Median full-run duration by selected target.
    times: BTreeMap<String, fastgate_analytics::timings::Dispatch>,
}

pub(in super::super) fn borrows_slots(kind: &RunKind) -> bool {
    matches!(kind, RunKind::Rust(_))
}

enum WorkerEvent {
    Capacity,
    Command(JobId, locks::Probe),
    Stopping(JobId),
    CaseFailed(JobId, RunId),
    /// A leaf's result, and why its processes could not be shown retired when they could not.
    Finished(JobId, RunId, Settled, Option<String>),
    /// The shared steps ended.
    Prepared(Box<retry::Done>),
}

impl Driver<'_, '_> {
    pub(super) fn parallel(&self, graph: Graph<RunId>) -> Result<super::Outcome, Failure> {
        let dir = super::super::super::run_dir(self.home, self.work.project, self.work.run_id)?;
        let started_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| Some((d.as_secs().try_into().ok()?, i64::from(d.subsec_nanos()))));
        let mut batch = Batch {
            services: Default::default(),
            width: self.width,
            peak_width: self.width,
            capacity_changed: true,
            graph,
            steps: Vec::new(),
            steps_said: reports::Said::default(),
            prepared: None,
            preparing: None,
            after_steps: false,
            active: BTreeMap::new(),
            shares: BTreeMap::new(),
            suites: Default::default(),
            spare: super::spare::Spare::new(dir.clone()),
            lending: None,
            results: BTreeMap::new(),
            report_bytes: 0,
            timing_bytes: 0,
            trace_stages: 0,
            spans: BTreeMap::new(),
            started: 0,
            interrupted: false,
            stopping: BTreeSet::new(),
            sampled: BTreeSet::new(),
            shared_metadata: None,
            before_handoff: None,
            baseline: Default::default(),
            snapshots: BTreeMap::new(),
            start_folders: BTreeMap::new(),
            builds: BuildFolder::Disk("no workload started".into()),
            allowance: None,
            warnings: Vec::new(),
            started_at,
            times: BTreeMap::new(),
        };
        self.settle_reused(&mut batch, &dir)?;
        batch.services = self.services(&batch.graph)?;
        let steps = self.shared_steps(&batch)?;
        self.command_flags(&batch);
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
        let (plan, selection) = (self.ctx.run_worker.as_ref(), self.work.selection);
        let copies = super::super::shared_copies(self.lease, plan, self.work.loaded, selection);
        let allowance = super::super::allowance(self.lease, &batch.builds, copies);
        batch.allowance = Some(allowance);
        batch.suites.open(&dir, allowance).map_err(fault)?;
        let driven = self.drive(&mut batch, &dir, steps);
        let safe = batch.active.is_empty() && batch.stranded().is_none();
        let retired = if batch.services.active() {
            batch
                .services
                .close(&self.service_grant(), safe)
                .map_err(services::service_fault)
        } else {
            Ok(())
        };
        if driven.is_err() || retired.is_err() || fastgate_diag::exit_code(&batch.warnings) != 0 {
            self.end_borrowed(&batch, &dir);
        }
        // Remove the coordinator's shared metadata file as soon as all workers have finished so
        // no keyed environment hashes remain in the run's log folder.
        if let Some(meta_ref) = batch.shared_metadata.take() {
            let _ = std::fs::remove_file(dir.path().join(&meta_ref.file));
        }
        if let Some(handoff_ref) = batch.before_handoff.take() {
            let _ = std::fs::remove_file(dir.path().join(&handoff_ref.file));
        }
        if let Err(mut failed) = driven {
            if let Err(more) = retired {
                failed.0.extend(more.0);
            }
            return Err(failed);
        }
        if let Err(more) = retired {
            batch.warnings.extend(more.0);
        }
        self.take_back_moved(&mut batch, &dir);
        if safe && !self.interrupt.requested() && fastgate_diag::exit_code(&batch.warnings) == 0 {
            self.publish_retired(&mut batch, &dir);
        }
        if !batch.interrupted
            && let Some(cache) = &claimed
            && let Some(passed) = batch.built_in_ram()
        {
            batch.warnings.extend(builds::settle(cache, passed));
        }
        report::render_selection(self, &dir, &mut batch)
    }

    /// Ends the older pass of each started leaf that used a shared service, in a run that could not
    /// vouch for its services to the end. A leaf's own worker sees only its own end. One that hands
    /// back a pass of its own was looked up, so its start ended the older one.
    fn end_borrowed(&self, batch: &Batch, dir: &fastgate_base::fs::claimed::Claimed) {
        if self.interrupt.requested() {
            return;
        }
        let loaded = self.work.loaded;
        let looked = |id: &JobId| match batch.results.get(id) {
            Some(Settled::Judged(packet)) => {
                let evidence = packet.worker.evidence.as_ref();
                evidence.is_some_and(|evidence| evidence.deferred.is_some())
            }
            _ => false,
        };
        let started = batch.spans.keys().filter(|id| !looked(id));
        let borrowed = started
            .map(JobId::run_name)
            .filter(|leaf| loaded.borrows_shared(&loaded.config.runs[*leaf]));
        let leaves = borrowed.map(str::to_owned).collect();
        self.work.end_passes(self.home, dir, &leaves, self.lease);
    }

    /// Place the builds left after reuse.
    fn place_builds(&self, batch: &mut Batch) -> builds::Placed {
        let left = ready_targets(batch);
        let (home, plan) = (self.home.root(), self.ctx.run_worker.as_ref());
        let checkout = (self.work.loaded, self.work.checkout);
        builds::place(self.lease, plan, home, checkout, &left)
    }

    fn drive(
        &self,
        batch: &mut Batch,
        dir: &fastgate_base::fs::claimed::Claimed,
        steps: Option<prepare::Steps<'_>>,
    ) -> Result<(), Failure> {
        let logs = LogDirectory::Invocation(dir.identity());
        let mut evidence = fastgate_run::verdict_cache::preparation::Evidence::new(dir);
        let mut saved = None;
        let mut next_sample = Instant::now() + locks::INTERVAL;
        let abort = AtomicBool::new(false);
        let (send, receive) = mpsc::channel();
        let mut charge = charge::Charge::new(self, batch, send.clone());
        let result = thread::scope(|scope| {
            let result = (|| {
                if let Some(steps) = steps {
                    let width = self.steps_width(batch);
                    let job = self.steps_job(&steps, width, (logs, batch))?;
                    let check = self.check_steps(batch);
                    let (send, abort) = (send.clone(), &abort);
                    thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            let unretired = std::cell::Cell::new(None);
                            let watch = launch::Watch {
                                demand: None,
                                send: &send,
                                abort,
                                unretired: &unretired,
                                // The steps start before any leaf, so nothing can have refused yet.
                                table: None,
                            };
                            // A panic still ends the steps with a fault, which stops the run and its
                            // workers: whether the steps' processes retired is not known.
                            let done =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    self.checked_steps(job, &watch, dir, check)
                                }))
                                .unwrap_or_else(|_| {
                                    Err(fault("the shared steps' supervisor panicked"))
                                });
                            // Leaves that need them read their files, so their tree must be gone.
                            let done = match unretired.take() {
                                Some(why) => Err(fault(format!(
                                    "the shared steps' process tree did not retire: {why}"
                                ))),
                                None => done,
                            };
                            let _ = send.send(WorkerEvent::Prepared(Box::new(done)));
                        })
                        .map_err(output_fault)?;
                    batch.preparing = Some(width);
                }
                loop {
                    for event in receive.try_iter() {
                        self.observe(batch, event)?;
                    }
                    if batch.services.lost() {
                        return Err(fault("a shared service exited while still in use"));
                    }
                    let interrupted = self.interrupt.requested();
                    if !interrupted
                        && self
                            .stop
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .is_none()
                    {
                        charge.update(self, batch)?;
                        self.recall_spare(batch);
                        self.start_ready(batch, logs, &mut evidence, |id, job, demand, table| {
                            let send = send.clone();
                            let abort = &abort;
                            thread::Builder::new()
                                .spawn_scoped(scope, move || {
                                    let unretired = std::cell::Cell::new(None);
                                    let serve = |request, reply| {
                                        scope.spawn(move || self.serve(request, reply));
                                    };
                                    let watch = launch::Watch {
                                        demand: demand.map(|d| {
                                            (
                                                std::sync::Mutex::new(Some(d)),
                                                &serve as &launch::Serve<'_>,
                                            )
                                        }),
                                        send: &send,
                                        abort,
                                        unretired: &unretired,
                                        table,
                                    };
                                    let result = std::panic::catch_unwind(
                                        std::panic::AssertUnwindSafe(|| {
                                            self.run_leaf(&id, &job, &watch)
                                        }),
                                    )
                                    .unwrap_or_else(|_| {
                                        unretired.set(Some("a local supervisor panicked".into()));
                                        Err(fault("a local supervisor panicked"))
                                    });
                                    let result = result.unwrap_or_else(Settled::Unjudged);
                                    if let Settled::Stopped(_) = result {
                                        let what = format!("{}-{}", job.run, id.run_name());
                                        self.work.open_ends(self.home, self.lease).stopped(&what);
                                    }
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
                    } else {
                        charge.drain(self, batch);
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
                    // Finished events already carry checked receipts. Only on
                    // interrupt, expose them to the signal writer before waiting
                    // for the remaining workers, which may outlive our grace.
                    let progress = (batch.results.len(), batch.stopping.len());
                    if interrupted && saved != Some(progress) {
                        batch.interrupted = true;
                        if let Ok(partial) = report::render_selection(self, dir, batch) {
                            crate::frame::stopped_worker::preserve(partial);
                        }
                        saved = Some(progress);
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
            // An error or a closed graph can leave an unstarted waiter.
            // Wake any outstanding startup before joining its supervisor.
            batch.services.cancel();
            result
        });
        if let Err(mut failure) = result {
            // Threads sent proof of retirement while the scope joined them.
            for event in receive.try_iter() {
                if matches!(event, WorkerEvent::Finished(..))
                    && let Err(why) = self.observe(batch, event)
                {
                    failure.0.extend(why.0);
                }
            }
            if let Err(why) = charge.finish(self, batch) {
                failure.0.extend(why.0);
            }
            return Err(failure);
        }
        charge.finish(self, batch)
    }

    fn start_ready(
        &self,
        batch: &mut Batch,
        logs: LogDirectory,
        evidence: &mut fastgate_run::verdict_cache::preparation::Evidence<'_>,
        mut launch: impl FnMut(
            JobId,
            TargetJob,
            Option<services::Demand>,
            Option<fastgate_lang_rust::builds::turn::Turns>,
        ) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let config = &self.work.loaded.config;
        let allowance = batch.allowance;
        let allowance = allowance.ok_or_else(|| fault("the run's memory is not known yet"))?;
        // Memory that may still be in use is never given out again, so no target starts, a Rust
        // one included; the run ends once its last worker did, and the rest count as not run.
        if batch.suites.closed().map_err(fault)? {
            return Ok(());
        }
        let mut ready = self.widths(batch);
        let runs: BTreeMap<JobId, RunId> = ready
            .keys()
            .map(|id| (id.clone(), RunId::generate()))
            .collect();
        let mut waits = Vec::new();
        for (id, threads) in &ready {
            let run = &config.runs[id.run_name()];
            // A Rust target takes the memory of its build and of each case itself.
            if borrows_slots(&run.kind) {
                continue;
            }
            let processes = self.processes(id.run_name(), *threads);
            let each = crate::languages::case_bytes(run);
            let begun = batch.suites.begin(runs[id].as_str(), processes, each);
            if !begun.map_err(fault)? {
                waits.push(id.clone());
            }
        }
        ready.retain(|id, _| !waits.contains(id));
        // A refusal written while the wave took its memory stops the whole wave, and what it took
        // goes back: no leaf of it starts, a Rust one included.
        if batch.suites.closed().map_err(fault)? {
            for id in ready.keys() {
                batch.suites.end(runs[id].as_str(), None).map_err(fault)?;
            }
            return Ok(());
        }
        // All pending leaves compete in the first plan, and those that need the shared steps in
        // the first plan after them. Later waves waited for width or for the single supervisor on
        // a host without parallel retirement.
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
        let initial_wave = batch.spans.is_empty() && batch.steps.is_empty();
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
                let coordinator_folders = coordinator_snapshot.as_ref().map(|_| {
                    batch
                        .start_folders
                        .get(id.run_name())
                        .cloned()
                        .unwrap_or_default()
                });
                // Every worker learns that some target may store a pass, so a builder that stores
                // none itself still names its compiler.
                let started_at = batch.started_at.filter(|_| !batch.snapshots.is_empty());
                let handoff = reused::accepts_handoff(config, id);
                let (shared, demand) = self.demand(&mut batch.services, id)?;
                let job = TargetJob {
                    shared,
                    prepared: batch
                        .prepared
                        .as_ref()
                        .filter(|_| prepare::needs_steps(&self.work.loaded.config, id))
                        .cloned()
                        .map(|mut prepared| {
                            if let Some(Ok(row)) = batch.baseline.get(id.run_name()) {
                                evidence.attach(&mut prepared.seal, &row.paths);
                                for peer in batch.active.keys().take(3) {
                                    prepared.seal.remember_peer(peer.run_name());
                                }
                            }
                            prepared
                        }),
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
                    build: borrows_slots(&config.runs[id.run_name()].kind).then_some(
                        crate::frame::worker::BuildShare {
                            threads: batch.width,
                            place: batch.started,
                        },
                    ),
                    builds: batch.builds.clone(),
                    allowance,
                    logs,
                    sample: batch.sampled.contains(id.run_name()),
                    shared_metadata: handoff.then(|| batch.shared_metadata.clone()).flatten(),
                    before_handoff: (initial_wave && handoff)
                        .then(|| batch.before_handoff.clone())
                        .flatten(),
                    coordinator_snapshot,
                    coordinator_folders,
                    started_at,
                    steps: None,
                };
                let run = job.run.clone();
                if let Some(build) = &job.build {
                    let told = batch.suites.starts(run.as_str(), build.place);
                    told.map_err(fault)?;
                }
                let funded = share(TargetShare::Ready, ShareMove::Fund(threads))?;
                batch.shares.insert(id.clone(), funded.clone());
                let launched = launch(id.clone(), job, demand, batch.suites.table());
                let step = match launched {
                    Ok(()) => ShareMove::Start,
                    Err(_) => {
                        batch.suites.end(run.as_str(), None).map_err(fault)?;
                        ShareMove::Unlaunched
                    }
                };
                batch.shares.insert(id.clone(), share(funded, step)?);
                launched?;
                batch.started += 1;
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
            return Err(failure);
        }
        Ok(())
    }

    /// Lends the spare threads to the Rust targets that run while no ready target could start on
    /// the run's free width, as one that needs more threads than are free cannot. It lends no
    /// more slots than the cases the run's memory funds.
    fn lend_spare(&self, batch: &mut Batch) {
        let can_borrow =
            |id: &JobId| borrows_slots(&self.work.loaded.config.runs[id.run_name()].kind);
        if !batch.active.keys().any(can_borrow) || self.startable(batch) {
            return;
        }
        let case = fastgate_lang_rust::jobs::CASE_BYTES;
        let cases = batch
            .allowance
            .map_or(0, |all| all.width(batch.width, case));
        batch.lend_unclaimed(cases);
    }

    /// How many processes the suite `name` starts on `threads` threads.
    fn processes(&self, name: &str, threads: u32) -> u32 {
        let loaded = self.work.loaded;
        let plan = self.ctx.run_worker.as_ref().and_then(|p| p.databases());
        let planned = plan.and_then(|work| work.copies.get(name)).copied();
        let run = &loaded.config.runs[name];
        let fixed = loaded.copy_width(run) > 1;
        let controller = run
            .kind
            .suite()
            .is_some_and(|suite| suite.runs_controller());
        super::suites::processes(threads, planned, fixed, controller)
    }

    /// Takes the lent spare threads back once a ready target could start on the run's free width.
    /// A case still running on a slot taken back holds its thread until it ends, so the target
    /// starts only on threads nothing runs on.
    fn recall_spare(&self, batch: &mut Batch) {
        if batch.spare.lends() && self.startable(batch) {
            batch.spare.recall();
        }
    }

    /// Whether a ready target could start on the threads the run's targets leave free, counting
    /// what the spare lent, and the cases still on slots it took back, as free.
    fn startable(&self, batch: &Batch) -> bool {
        !self.widths_over(batch, &batch.claimed()).is_empty()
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
        self.widths_over(batch, &batch.held())
    }

    /// The ready leaves that start now, and each one's width, when `active` holds the widths that
    /// are not free.
    fn widths_over(&self, batch: &Batch, active: &[u32]) -> BTreeMap<JobId, u32> {
        let config = &self.work.loaded.config;
        // While the shared steps run, only the leaves that need none may start.
        let allowed = batch.services.ready();
        let mut ready = batch
            .graph
            .nodes()
            .filter(|id| batch.graph.state(id) == Some(State::Ready))
            .filter(|id| !prepare::waits_for_steps(config, batch, id))
            .filter(|id| batch.services.allows(id, &allowed))
            .peekable();
        if ready.peek().is_none() {
            return BTreeMap::new();
        }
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
                self.ctx
                    .run_worker
                    .as_ref()
                    .and_then(|p| p.databases())
                    .and_then(|work| work.copies.get(name))
                    .map_or_else(
                        || self.work.loaded.copy_width(&config.runs[name]),
                        |count| count - 1,
                    ),
            )
        });
        let parallel = self.parallel_for(batch);
        fastgate_run::width::split(batch.width, active, parallel, ready, backfill)
    }

    fn observe(&self, batch: &mut Batch, event: WorkerEvent) -> Result<(), Failure> {
        match event {
            WorkerEvent::Capacity => batch.capacity_changed = true,
            WorkerEvent::Prepared(done) => {
                batch.preparing = None;
                let ((mut prepared, reports, said), revisions) = (*done)?;
                if let Some(note) = &mut prepared.seal.change
                    && !batch.spans.is_empty()
                {
                    let mask = fastgate_run::session::run_redactor(
                        &self.work.loaded.config,
                        self.work.filter,
                    );
                    fastgate_run::verdict_cache::preparation_note::overlap(
                        note,
                        batch.spans.keys().map(JobId::run_name),
                        &mask,
                        "during preparation",
                    );
                }
                for (name, row) in &revisions {
                    if let Ok(row) = row {
                        batch.snapshots.insert(name.clone(), row.snapshot.clone());
                    }
                }
                batch.baseline = revisions;
                batch.steps.extend(reports);
                batch.steps_said = said;
                batch.prepared = Some(prepared);
                batch.after_steps = true;
            }
            WorkerEvent::Stopping(id) => {
                batch.stopping.insert(id);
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
                let gone = unretired.is_none();
                let settled = batch.suites.end(run.as_str(), unretired.as_deref());
                batch.settle_share(&id, unretired)?;
                settled.map_err(fault)?;
                let mut completion = result.completion();
                if matches!(result, Settled::Expired(_)) && batch.services.includes(&id) {
                    completion = Completion::Unjudged;
                }
                if batch.services.includes(&id)
                    && let Err(why) = batch.services.release(&self.service_grant(), &id, gone)
                {
                    // The charge is still held. Close admission but preserve the
                    // clients' own results alongside the failed retirement.
                    batch.warnings.extend(services::service_fault(why).0);
                    completion = Completion::Failed(StopReason::CouldNotRun);
                }
                if let Some(prepared) = &mut batch.prepared
                    && completion != Completion::Blocked
                {
                    prepared.seal.remember_peer(id.run_name());
                }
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
}

/// The share after `step`, or a fault when the share does not allow it.
fn share(from: TargetShare, step: ShareMove) -> Result<TargetShare, Failure> {
    from.advance(step)
        .map_err(|illegal| fault(illegal.to_string()))
}

/// The targets whose leaves are still ready.
fn ready_targets(batch: &Batch) -> Vec<String> {
    let ready = |id: &&JobId| batch.graph.state(id) == Some(State::Ready);
    let left = batch.graph.nodes().filter(ready);
    left.map(|id| id.names().0.to_owned()).collect()
}

impl Batch {
    /// The threads no target may start on: those that targets hold, and those on which a case still
    /// runs though the worker that held them was killed.
    fn held(&self) -> Vec<u32> {
        let orphaned = Some(self.spare.orphaned()).filter(|threads| *threads > 0);
        let mut held = self.claimed();
        held.extend(orphaned);
        held
    }

    /// The threads the run's work uses now: what its targets hold, the slots lent of the rest, and
    /// what a build takes beyond the share of its own target. With `most`, a build that has not
    /// started yet gets no more compiler jobs than that.
    fn in_use(&self, most: Option<u32>) -> Result<u32, Failure> {
        Ok(self.used(self.suites.building(most).map_err(fault)?))
    }

    /// The same while the worker of that run builds with that many compiler jobs.
    fn used(&self, building: Option<(String, u32)>) -> u32 {
        let held = self.held().into_iter().fold(0, u32::saturating_add);
        let beyond = building.map_or(0, |(member, jobs)| {
            let mut runs = self.active.iter();
            let own = runs.find(|(_, run)| run.as_str() == member);
            let share = own.and_then(|(id, _)| self.shares.get(id)?.held());
            jobs.saturating_sub(share.unwrap_or(0))
        });
        let lent = self.spare.threads();
        held.saturating_add(lent).saturating_add(beyond)
    }

    /// Lends the threads that neither a target nor the shared steps hold, so the run has at most
    /// `cases` slots in all.
    fn lend_unclaimed(&mut self, cases: u32) {
        self.spare.lend(cases, self.claimed());
    }

    /// The widths the run's targets and its shared steps hold, without the spare's slots.
    fn claimed(&self) -> Vec<u32> {
        let held = self.shares.values().filter_map(TargetShare::held);
        held.chain(self.preparing).collect()
    }

    /// Moves a finished leaf's share to exited, then returns its width when its processes are
    /// shown retired, or keeps it stranded when they are not.
    fn settle_share(&mut self, id: &JobId, unretired: Option<String>) -> Result<(), Failure> {
        let started = self
            .shares
            .remove(id)
            .ok_or_else(|| fault("the report named a leaf that holds no share"))?;
        let exited = share(started, ShareMove::Exit)?;
        let settled = match unretired {
            Some(why) => share(exited, ShareMove::Strand(why))?,
            None => share(share(exited, ShareMove::Retire)?, ShareMove::Return)?,
        };
        self.shares.insert(id.clone(), settled);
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

    fn checkpoint(&self) -> bool {
        self.interrupted && !self.active.is_empty()
    }

    fn take(&mut self, id: &JobId) -> Result<Option<Settled>, Failure> {
        if self.checkpoint() {
            if let Some(result) = self.results.get(id) {
                return Ok(Some(result.for_stop()));
            }
            if self.stopping.contains(id) {
                return Ok(Some(Settled::Stopped("the run was interrupted".into())));
            }
            if self.active.contains_key(id) {
                return Ok(Some(Settled::Unjudged(fault(
                    "interrupted before execution could be verified",
                ))));
            }
        }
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
            Some(State::Ready) if let Some(why) = self.suites.refusal() => Ok(Some(
                Settled::NotRun(format!("not started, because the run stopped: {why}")),
            )),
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
