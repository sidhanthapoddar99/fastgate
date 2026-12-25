//! Dispatch the ready graph using the enclosing lease's CPU width.

mod charge;
mod launch;
mod order;
mod prepare;
mod recipes;
mod report;
mod retry;
mod reused;
mod services;
mod turns;

use super::super::builds;
use super::super::idle::{During, Looks};
use super::share::{ShareMove, TargetShare};
use super::{
    Channel, Command, Driver, Failed, Failure, ObservedExit, ObservedRun, Recipe, Retired,
    TargetJob, WorkerPlan, capture_fault, code, fault, output_fault, reports,
};
use crate::commands::recipes::Due;
use crate::commands::run::Stands;
use crate::frame::LogDirectory;
use crate::frame::worker::{BuildFolder, Coordinator, LeafWork, SharedSteps, Starts};
use fastgate_base::RunId;
use fastgate_base::wait_for::WaitFor;
use fastgate_diag::Diagnostic;
use fastgate_exec::process::capture::locks;
use fastgate_lang_rust::builds::turn::{Lack, Suite};
use fastgate_run::machine::Allowance;
use fastgate_run::session::{
    StopReason,
    graph::{Completion, Graph, Observation, State},
    resource_order::Stop,
};
use fastgate_run::verdict_cache::Waited;
use fastgate_run::verdict_cache::built_beside::Builds;
use fastgate_run::verdict_cache::unsettled::{Unsettled, may_not_fit};
use fastgate_run::width::{Ready, split};
use fastgate_workspace::config::JobId;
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

impl Batch {
    fn allowance(&self) -> Result<Allowance, Failure> {
        let known = self.allowance;
        known.ok_or_else(|| fault("the run's memory is not known yet"))
    }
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
            Self::Judged(packet) => match packet.worker.leaf() {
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
    reason: WaitFor,
}

struct Batch {
    services: fastgate_run::session::RunServices,
    /// Current funded width. Only the dispatch thread changes it.
    width: u32,
    /// The most threads the run may get while it runs. A Rust worker lives through such a change, so
    /// it is told this number, and the table of the run's slots holds it to the width at any moment.
    most: u32,
    peak_width: u32,
    capacity_changed: bool,
    graph: Graph<RunId>,
    steps: Vec<Value>,
    /// What the shared recipes' worker said.
    steps_said: reports::Said,
    prepared: Option<fastgate_run::session::Prepared>,
    /// The threads the shared steps hold while they run, and the run of their worker. Only the
    /// leaves that need no step start until they end.
    preparing: Option<(u32, RunId)>,
    /// The leaves that wait for recipes, which run beside the others.
    recipes: recipes::Awaited,
    /// The shared steps ended and no leaf that needs them has started yet, so those that start
    /// next waited for the run's setup.
    after_steps: bool,
    /// The leaves whose workers run.
    active: BTreeMap<JobId, RunId>,
    /// Every started leaf's share of the width, which goes back only once it is shown retired.
    shares: BTreeMap<JobId, TargetShare>,
    /// What each leaf that could start waited for when leaves last started.
    waits: BTreeMap<JobId, WaitFor>,
    /// The slots and the memory of the run's suites, beside its Rust builds and cases.
    suites: super::suites::Suites,
    /// The targets that take turns, because they build in one folder.
    turns: turns::Turns,
    /// Each leaf's place in the run's order, from 1. The shared steps go before them all.
    places: BTreeMap<JobId, u32>,
    /// The Rust targets that build ahead of their turn. Their tests wait for the targets before them.
    held: BTreeSet<JobId>,
    results: BTreeMap<JobId, Settled>,
    report_bytes: usize,
    timing_bytes: usize,
    trace_stages: usize,
    spans: BTreeMap<JobId, JobSpan>,
    interrupted: bool,
    /// Workers proved to have executed when asked to stop. A submission
    /// alone cannot prove whether a worker reached exec before the interrupt.
    stopping: BTreeSet<JobId>,
    /// The targets the run's reuse decision drew for a verification sample, whose workers run
    /// them fresh to compare with their matching passes.
    sampled: BTreeSet<String>,
    /// What the coordinator's look left for the workers of the targets that run.
    handoff: Option<reused::Handoff>,
    /// What the run waited for in vain before its first worker.
    waited: Waited,
    /// What each leaf that needs steps depended on at the last look before its worker.
    baseline: fastgate_run::verdict_cache::preparation::Revisions,
    /// Where the build tools of the leaves that run write in the checkout.
    writes: Builds,
    /// From where each leaf that may store a pass starts: the look before the first worker or, for
    /// one that needs the shared steps, the look after them.
    starts: Starts,
    /// The leaves that store no pass, because the shared steps never left their inputs alone.
    unsettled: Unsettled,
    /// Where every worker's Cargo builds go.
    builds: BuildFolder,
    /// The memory that the run's builds and test processes share, once it is known.
    allowance: Option<Allowance>,
    /// How often the run had met its hard memory cap before its first worker.
    ooms: Option<u64>,
    /// What the run warns about its RAM build folder.
    warnings: Vec<Diagnostic>,
    /// Median full-run duration by selected target.
    times: BTreeMap<String, fastgate_analytics::timings::Dispatch>,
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
    /// A recipe ended, or it stays as it is.
    Made(String),
    /// All recipes ended.
    Cooked(Box<recipes::Cooked>),
}

/// Why a leaf starts only now. One that could have started before says what it `waited` for then,
/// also when it is the first to start after what it had to wait for: `begins` says whether that is
/// the run's setup or the shared scripts.
fn reason(begins: Option<WaitFor>, waited: Option<WaitFor>, parallel: bool) -> WaitFor {
    match (begins, waited) {
        (None, _) if !parallel => WaitFor::Serial,
        (_, Some(why)) if parallel => why,
        (Some(begins), _) => begins,
        (None, _) => WaitFor::Threads,
    }
}

#[test]
fn a_leaf_says_what_it_waited_for_last() {
    let (setup, step) = (Some(WaitFor::Setup), Some(WaitFor::Step));
    for (begins, waited, parallel, why) in [
        (setup, None, true, WaitFor::Setup),
        (setup, Some(WaitFor::Memory), true, WaitFor::Memory),
        (step, None, true, WaitFor::Step),
        (step, Some(WaitFor::Memory), true, WaitFor::Memory),
        (step, None, false, WaitFor::Step),
        (None, Some(WaitFor::Copies), true, WaitFor::Copies),
        (None, None, true, WaitFor::Threads),
        (setup, None, false, WaitFor::Setup),
        (None, Some(WaitFor::Threads), false, WaitFor::Serial),
    ] {
        let told = reason(begins, waited, parallel);
        assert_eq!(told, why, "{begins:?} {waited:?}");
    }
}

/// The threads of a run of `width` that it has until its work ends, when it was `granted` so many. A
/// run that `borrows` can lose what it got beyond its grant before a worker looks, and the worker
/// takes no job for more than its run has.
fn kept(width: u32, granted: u32, borrows: bool) -> u32 {
    let most = if borrows { granted } else { u32::MAX };
    width.min(most).max(1)
}

/// The threads that a suite is told of the `threads` it would get, when it holds `slots` of the run's.
/// A pool of few workers holds fewer slots than it has threads. The queue may charge the run for no
/// more than it has [`kept`] and what is held, so of the rest the suite is told what is kept.
fn told(threads: u32, slots: u32, kept: u32) -> u32 {
    threads.min(kept).max(slots)
}

/// The part of the run's `threads` for the cases of each of `targets` Rust targets. A case may call
/// Cargo itself, and those of every target may do so at once.
fn part(threads: u32, targets: usize) -> u32 {
    (threads / u32::try_from(targets).unwrap_or(u32::MAX).max(1)).max(1)
}

#[cfg(test)]
#[test]
fn a_target_is_told_no_thread_that_its_run_can_lose() {
    assert_eq!(kept(8, 6, true), 6, "two of the eight are borrowed");
    assert_eq!(kept(3, 6, true), 3, "the run gave three back");
    assert_eq!(kept(0, 6, true), 1);
    assert_eq!(kept(8, 1, false), 8, "what a run grows by stays its own");
}

#[cfg(test)]
#[test]
fn a_suite_is_told_no_borrowed_thread_that_it_holds_no_slot_for() {
    assert_eq!(told(12, 2, 8), 8, "a pool of two workers");
    assert_eq!(told(12, 10, 8), 10, "the run stays charged for ten");
    assert_eq!(told(12, 12, 8), 12, "a suite of a slot a thread");
    assert_eq!(told(6, 2, 8), 6, "within what the run keeps");
}

impl Driver<'_, '_> {
    /// Whether the run may ask the queue for more, or give some back.
    fn owns_grant(&self) -> bool {
        let plan = self.ctx.run_worker.as_ref();
        super::super::owns_grant(self.lease, plan, self.work.run_id)
    }

    pub(super) fn parallel(&self, graph: Graph<RunId>) -> Result<super::Outcome, Failure> {
        let dir = super::super::super::run_dir(self.home, self.work.project, self.work.run_id)?;
        let mut batch = Batch {
            services: Default::default(),
            width: self.width,
            most: self.width,
            peak_width: self.width,
            capacity_changed: true,
            graph,
            steps: Vec::new(),
            steps_said: reports::Said::default(),
            prepared: None,
            preparing: None,
            recipes: Default::default(),
            after_steps: false,
            active: BTreeMap::new(),
            shares: BTreeMap::new(),
            waits: BTreeMap::new(),
            suites: Default::default(),
            turns: Default::default(),
            places: BTreeMap::new(),
            held: BTreeSet::new(),
            results: BTreeMap::new(),
            report_bytes: 0,
            timing_bytes: 0,
            trace_stages: 0,
            spans: BTreeMap::new(),
            interrupted: false,
            stopping: BTreeSet::new(),
            sampled: BTreeSet::new(),
            handoff: None,
            waited: (self.work.answered).map_or_else(Waited::default, |a| a.waited.clone()),
            baseline: Default::default(),
            writes: Builds::default(),
            starts: Starts::new(),
            unsettled: Unsettled::new(),
            builds: BuildFolder::Disk("no workload started".into()),
            allowance: None,
            ooms: super::super::cap_ooms(self.lease),
            warnings: Vec::new(),
            times: BTreeMap::new(),
        };
        let due = self.begin_recipes(&mut batch, &dir)?;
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
        batch.places = batch.graph.nodes().cloned().zip(1..).collect();
        batch.turns = self.turns(&batch.graph);
        let (folder, claimed) = self.place_builds(&mut batch);
        batch.builds = folder;
        let (plan, selection) = (self.ctx.run_worker.as_ref(), self.work.selection);
        let copies = super::super::shared_copies(self.lease, plan, self.work.loaded, selection);
        let allowance = super::super::allowance(self.lease, &batch.builds, copies);
        batch.allowance = Some(allowance);
        let place = super::super::Place {
            run: &dir,
            memory: self.capture.memory(),
        };
        batch
            .suites
            .open(place, allowance, batch.width)
            .map_err(fault)?;
        let targets = batch.graph.nodes().map(JobId::run_name);
        let config = &self.work.loaded.config;
        let limits = self.owns_grant().then_some(self.limits);
        let table = || batch.suites.table();
        let looks = Looks::new((self.lease, limits), config, targets, table);
        let driven = looks.during(|| self.drive(&mut batch, &dir, (steps, due)));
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
            self.end_borrowed(&mut batch, &dir);
        }
        // No worker is left to read it.
        batch.handoff = None;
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
    fn end_borrowed(&self, batch: &mut Batch, dir: &fastgate_base::fs::claimed::Claimed) {
        if self.interrupt.requested() {
            return;
        }
        let loaded = self.work.loaded;
        let looked = |id: &JobId| match batch.results.get(id) {
            Some(Settled::Judged(packet)) => {
                let evidence = packet.worker.leaf();
                evidence.is_some_and(|evidence| evidence.deferred.is_some())
            }
            _ => false,
        };
        let started = batch.spans.keys().filter(|id| !looked(id));
        let borrowed = started
            .map(JobId::run_name)
            .filter(|leaf| loaded.borrows_shared(&loaded.config.runs[*leaf]));
        let leaves = borrowed.map(str::to_owned).collect();
        let lease = (self.lease, Stands::Inside);
        let (said, _) = self.work.end_passes(self.home, dir, &leaves, lease);
        batch.warnings.extend(said);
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
        (steps, due): (Option<(JobId, SharedSteps)>, Option<Due>),
    ) -> Result<(), Failure> {
        let logs = LogDirectory::Invocation(dir.identity());
        let hand_over = || self.lease.hand_over();
        let mut evidence = fastgate_run::verdict_cache::preparation::Evidence::new(&hand_over);
        let mut saved = None;
        let mut next_sample = Instant::now() + locks::INTERVAL;
        let abort = AtomicBool::new(false);
        let (send, receive) = mpsc::channel();
        let mut charge = charge::Charge::new(self, batch, send.clone());
        batch.most = charge.most(batch.width);
        let result = thread::scope(|scope| {
            let result = (|| {
                if let Some((leaf, steps)) = steps {
                    let (run, width) = (RunId::generate(), self.steps_width(batch));
                    let place = (&batch.builds, batch.allowance()?, logs);
                    let job = self.job(&leaf, (run.clone(), width), place)?;
                    self.fund_steps(batch, run.as_str(), width)?;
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
                                    self.checked_steps((job, steps), &watch, dir, check)
                                }))
                                .unwrap_or_else(|_| {
                                    Err(fault("the shared recipes' supervisor panicked"))
                                });
                            // Leaves that need them read their files, so their tree must be gone.
                            let done = match unretired.take() {
                                Some(why) => Err(fault(format!(
                                    "the shared recipes' process tree did not retire: {why}"
                                ))),
                                None => done,
                            };
                            let _ = send.send(WorkerEvent::Prepared(Box::new(done)));
                        })
                        .map_err(output_fault)?;
                    batch.preparing = Some((width, run));
                }
                if let Some(due) = due {
                    self.cook_beside(scope, batch, (due, dir), (send.clone(), &abort))?;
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
                        self.settle_free(batch, dir)?;
                        charge.update(self, batch)?;
                        self.start_ready(batch, logs, &mut evidence, |id, job, demand, table| {
                            let (job, leaf) = job;
                            let send = send.clone();
                            let abort = &abort;
                            thread::Builder::new()
                                .spawn_scoped(scope, move || {
                                    let unretired = std::cell::Cell::new(None);
                                    let serve = |request, reply| {
                                        let job = job.clone();
                                        scope.spawn(move || self.serve(&job, request, reply));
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
                                            self.run_leaf(&id, (&job, leaf), &watch)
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
                        batch.suites.leave(|_| false).map_err(fault)?;
                        charge.drain(self, batch);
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

    /// The job of a worker whose run is `run`, on `threads` threads, for the leaf `id`.
    fn job(
        &self,
        id: &JobId,
        (run, threads): (RunId, u32),
        (builds, allowance, logs): (&BuildFolder, Allowance, LogDirectory),
    ) -> Result<TargetJob, Failure> {
        let (target, part) = id.names();
        Ok(TargetJob {
            selection: self.work.selection.to_vec(),
            target: target.into(),
            part: part.map(str::to_owned),
            registration: self.lease.registration(),
            coordinator: Coordinator::current(RunId::new(self.work.run_id)?)?,
            run,
            threads,
            builds: builds.clone(),
            allowance,
            logs,
            seen: self.work.picked.seen.clone().unwrap_or_default(),
        })
    }

    fn start_ready(
        &self,
        batch: &mut Batch,
        logs: LogDirectory,
        evidence: &mut fastgate_run::verdict_cache::preparation::Evidence<'_>,
        mut launch: impl FnMut(
            JobId,
            (TargetJob, LeafWork),
            Option<services::Demand>,
            Option<fastgate_lang_rust::builds::turn::Turns>,
        ) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let config = &self.work.loaded.config;
        let rust_part = self.rust_part(batch);
        let allowance = batch.allowance()?;
        // Memory that may still be in use is never given out again, so no target starts, a Rust
        // one included; the run ends once its last worker did, and the rest count as not run.
        if batch.suites.closed().map_err(fault)? {
            return Ok(());
        }
        let mut ready = self.widths(batch);
        let runs = self.fund(batch, &mut ready)?;
        ready.retain(|id, _| runs.contains_key(id));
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
        let left = self.waits(batch, &ready);
        let waited = std::mem::replace(&mut batch.waits, left);
        let late = batch.recipes.take_waiting(ready.keys());
        let why = |id: &JobId| {
            let after_steps = after_steps && prepare::needs_steps(config, id);
            let begins = match after_steps || late.contains(id) {
                true => Some(WaitFor::Step),
                false => first.then_some(WaitFor::Setup),
            };
            reason(begins, waited.get(id).copied(), parallel)
        };
        let beside = match parallel {
            true => recipes::beside(&config.recipes, batch),
            false => BTreeSet::new(),
        };
        let initial_wave = batch.spans.is_empty() && batch.prepared.is_none();
        let early: BTreeSet<_> = ready
            .keys()
            .filter(|id| batch.graph.waits(id))
            .cloned()
            .collect();
        let result = batch.graph.submit_ready_where(
            |id| ready.contains_key(id),
            |id| {
                let threads = ready[id];
                let mut logs = logs;
                if matches!(id, JobId::Target(name) if !config.runs[name].needs.is_empty())
                    && let LogDirectory::Invocation(identity) = logs
                {
                    logs = LogDirectory::GraphJob(identity);
                }
                let handoff = batch.handoff.as_ref();
                let handoff = handoff.filter(|_| reused::accepts_handoff(config, id));
                let (shared, demand) = self.demand(&mut batch.services, id)?;
                let run = runs[id].clone();
                let job = self.job(id, (run.clone(), threads), (&batch.builds, allowance, logs))?;
                let mut leaf = LeafWork {
                    shared,
                    waited: batch.waited.clone(),
                    beside: beside.clone(),
                    prepared: batch
                        .prepared
                        .as_ref()
                        .filter(|_| prepare::needs_steps(config, id))
                        .cloned()
                        .map(|mut prepared| {
                            let unsettled = batch.unsettled.get(id.run_name());
                            prepared.seal.unsettled = unsettled.map(|found| found.why.clone());
                            prepared.seal.unanswered =
                                unsettled.and_then(|found| found.unanswered.clone());
                            if let Some(Ok(row)) = batch.baseline.get(id.run_name()) {
                                evidence.attach(&mut prepared.seal, &row.paths);
                                prepared.seal.beside.clone_from(&row.beside);
                                for peer in batch.active.keys().take(3) {
                                    prepared.seal.remember_peer(peer.run_name());
                                }
                            }
                            prepared
                        }),
                    databases: self
                        .ctx
                        .run_worker
                        .as_ref()
                        .and_then(|plan| plan.databases())
                        .cloned(),
                    build: super::super::is_rust(&config.runs[id.run_name()].kind).then_some(
                        crate::frame::worker::BuildShare {
                            threads: batch.most,
                            part: rust_part,
                            place: batch.places[id],
                        },
                    ),
                    sample: batch.sampled.contains(id.run_name()),
                    shared_metadata: handoff
                        .and_then(|files| files.metadata.as_ref())
                        .map(|file| file.seal.clone()),
                    before_handoff: handoff
                        .filter(|_| initial_wave && !late.contains(id))
                        .and_then(|files| files.looks.as_ref())
                        .map(|file| file.seal.clone()),
                    start: batch.starts.get(id.run_name()).cloned(),
                    shares_passes: !batch.starts.is_empty(),
                    gate_run_began_ms: (self.ctx.run_worker.as_ref())
                        .and_then(|plan| plan.gate_run_began_ms(self.work.started)),
                };
                // The shared steps may have made what a tool waited for.
                if leaf.prepared.is_some() {
                    leaf.waited.reopen();
                }
                if let Some(build) = &leaf.build {
                    let told = batch.suites.starts(run.as_str(), build.place);
                    told.map_err(fault)?;
                    if early.contains(id) {
                        batch.suites.holds(run.as_str(), true).map_err(fault)?;
                        batch.held.insert(id.clone());
                    }
                }
                let funded = share(TargetShare::Ready, ShareMove::Fund(self.slots(id, threads)))?;
                batch.shares.insert(id.clone(), funded.clone());
                let launched = launch(id.clone(), (job, leaf), demand, batch.suites.table());
                let step = match launched {
                    Ok(()) => ShareMove::Start,
                    Err(_) => {
                        batch.suites.end(run.as_str(), None).map_err(fault)?;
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
                        reason: why(id),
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

    /// The run of each leaf in `ready` that may start now: every Rust one, whose builds and cases
    /// take their room themselves, and each suite whose slots and memory are free. The others wait
    /// in the run's line. A suite with a range of copies may get fewer slots than it asked for, and
    /// `ready` then gives it that many threads.
    fn fund(
        &self,
        batch: &mut Batch,
        ready: &mut BTreeMap<JobId, u32>,
    ) -> Result<BTreeMap<JobId, RunId>, Failure> {
        let config = &self.work.loaded.config;
        batch
            .suites
            .leave(|id| ready.contains_key(id))
            .map_err(fault)?;
        let window = std::cell::OnceCell::new();
        let mut runs = BTreeMap::new();
        // In the run's order, so of two that fit only one at a time the first gets the room.
        let mut order: Vec<_> = ready.iter_mut().collect();
        order.sort_by_key(|(id, _)| batch.places[*id]);
        for (id, threads) in order {
            let run = &config.runs[id.run_name()];
            if self.is_rust(id) {
                runs.insert(id.clone(), RunId::generate());
                continue;
            }
            let slots = self.slots(id, *threads);
            let least = self.least_slots(id, slots);
            let suite = Suite {
                place: batch.places[id],
                slots,
                least,
                processes: self.processes(id.run_name(), *threads),
                each: crate::languages::case_bytes(run),
                passes: order::passes(batch, id, &window),
            };
            if let Some((run, got)) = batch.suites.start(id, suite).map_err(fault)? {
                if got < slots {
                    *threads = got;
                }
                runs.insert(id.clone(), run);
            }
        }
        Ok(runs)
    }

    /// The turns of the leaves that no stored pass has answered.
    fn turns(&self, graph: &Graph<RunId>) -> turns::Turns {
        let project = (self.work.loaded, self.home, self.work.project);
        let left = graph
            .nodes()
            .filter(|id| graph.state(id) == Some(State::Ready));
        crate::languages::of_project(project, None, |languages| {
            turns::Turns::of(self.work.loaded, languages, &self.lease.env(), left)
        })
    }

    /// What each leaf that could start and is not in `started` waits for: a build in its folder, the
    /// run's memory, what its service lacks, or threads.
    fn waits(&self, batch: &Batch, started: &BTreeMap<JobId, u32>) -> BTreeMap<JobId, WaitFor> {
        let allowed = batch.services.ready();
        let stop = match batch.services.stop() {
            Some(Stop::Copies) => WaitFor::Copies,
            _ => WaitFor::Memory,
        };
        let taken = batch.turns.taken(batch.active.keys().chain(started.keys()));
        let graph = &batch.graph;
        let left = graph.nodes().filter(|id| {
            graph.state(id) == Some(State::Ready)
                && !started.contains_key(*id)
                && !prepare::waits_for_steps(&self.work.loaded.config, batch, id)
        });
        left.map(|id| {
            let why = match batch.suites.lacks(id) {
                _ if graph.waits(id) => WaitFor::Serial,
                _ if !batch.turns.free(id, &taken) => WaitFor::Build,
                Some(Lack::Memory) => WaitFor::Memory,
                _ if batch.services.allows(id, &allowed) => WaitFor::Threads,
                _ => stop,
            };
            (id.clone(), why)
        })
        .collect()
    }

    /// The slots the leaf `id` holds while it runs on `threads` threads: none for a Rust target.
    fn slots(&self, id: &JobId, threads: u32) -> u32 {
        let name = id.run_name();
        if self.is_rust(id) {
            return 0;
        }
        super::suites::slots(threads, self.planned(name, threads))
    }

    /// The fewest of its `slots` that the suite `id` starts on beside the cases that run now: all of
    /// them, or fewer with a range of copies.
    fn least_slots(&self, id: &JobId, slots: u32) -> u32 {
        self.range_start(id.run_name())
            .map_or(slots, |least| least.min(slots))
    }

    fn databases(&self) -> Option<&crate::frame::worker::DatabaseWork> {
        self.ctx.run_worker.as_ref().and_then(|p| p.databases())
    }

    /// The fewest threads the pool `name` starts on, when the run planned its copies. With a range
    /// of them it keeps the number of workers it starts with, so it takes at least half of those that
    /// the plan funds beside the controller, and never fewer than its range allows.
    fn range_start(&self, name: &str) -> Option<u32> {
        let workers = self.copies(name)? - 1;
        let loaded = self.work.loaded;
        let range = loaded.copy_range(&loaded.config.runs[name]);
        Some(range.map_or(workers, |(min, _)| workers.div_ceil(2).max(min - 1)))
    }

    /// The copies of the pool `name`, its controller's included, when the run planned them.
    fn copies(&self, name: &str) -> Option<u32> {
        self.databases()?.copies.get(name).copied()
    }

    /// The processes of the pool `name` on `threads` threads, its controller included, as far as
    /// the run's memory funds them: one for each copy, or the workers the run serves databases to.
    fn planned(&self, name: &str, threads: u32) -> Option<u32> {
        let kind = &self.work.loaded.config.runs[name].kind;
        let served = || {
            kind.suite()?.worker_database()?;
            let most = self.databases()?.served;
            (most > 0).then_some(most + 1)
        };
        let most = self.copies(name).or_else(served)?;
        Some(fastgate_run::session::copies_on(most, threads))
    }

    /// How many processes the suite `name` starts on `threads` threads.
    fn processes(&self, name: &str, threads: u32) -> u32 {
        let loaded = self.work.loaded;
        let run = &loaded.config.runs[name];
        let suite = run.kind.suite();
        let fixed = Some(loaded.copy_width(run)).filter(|copies| *copies > 1);
        let fixed = fixed.or_else(|| suite?.fixed_processes());
        super::suites::processes(
            threads,
            self.planned(name, threads).or(fixed),
            suite.is_some_and(|suite| suite.runs_controller()),
        )
    }

    fn parallel_for(&self, batch: &Batch) -> bool {
        self.parallel && !batch.prepared.as_ref().is_some_and(|p| p.serial())
    }

    /// The ready leaves that may start now, and each one's width. The suites and the shared steps
    /// divide the run's threads, and leave the Rust targets as many as their work asks for. A Rust
    /// target itself starts at once, is told how many cases it may run at once, and each of them takes
    /// a slot of its own.
    fn widths(&self, batch: &Batch) -> BTreeMap<JobId, u32> {
        let config = &self.work.loaded.config;
        // While the shared steps run, only the leaves that need none may start.
        let allowed = batch.services.ready();
        let mut taken = batch.turns.taken(batch.active.keys());
        let mut ready = batch
            .graph
            .nodes()
            .filter(|id| batch.graph.state(id) == Some(State::Ready))
            .filter(|id| !prepare::waits_for_steps(config, batch, id))
            .filter(|id| !batch.graph.waits(id) || self.starts_early(batch, id))
            .filter(|id| batch.services.allows(id, &allowed))
            .filter(|id| batch.turns.take(id, &mut taken))
            .peekable();
        if ready.peek().is_none() {
            return BTreeMap::new();
        }
        let parallel = self.parallel_for(batch);
        // The tests of a target that comes after another one need no thread yet.
        let by_test = |id: &JobId| parallel && self.is_rust(id) && !batch.graph.waits(id);
        let held = order::held(batch, by_test);
        let is_rust = |id: &&JobId| self.is_rust(id);
        if !parallel && ready.peek().is_some_and(is_rust) {
            let first = ready.next().filter(|_| held.is_empty());
            return self.rust_widths(batch, first.into_iter());
        }
        let (mut rust, suites): (Vec<_>, Vec<_>) = ready.partition(is_rust);
        // A place of a worker goes first to a target that can run its tests.
        rust.sort_by_key(|id| batch.graph.waits(id));
        let rust = rust.into_iter().filter(|_| parallel);
        let window = std::cell::OnceCell::new();
        let ends_first = |id: &JobId, beside: Option<&JobId>, times| {
            order::ends_first(batch, (id, beside), times, &window)
        };
        let suites = suites.into_iter().map(|id| {
            let run = &config.runs[id.run_name()];
            Ready {
                id: id.clone(),
                kind: &run.kind,
                work: order::work(&batch.times, id),
                at_least: order::takes_more(id, &run.kind),
                cases: order::cases(&batch.times, id),
                copies: self.work.loaded.copy_width(run),
                least: self.range_start(id.run_name()).unwrap_or(1),
            }
        });
        let mut widths = split(batch.width, &held, parallel, suites, ends_first);
        let kept = self.kept(batch);
        for (id, threads) in &mut widths {
            *threads = told(*threads, self.slots(id, *threads), kept);
        }
        widths.extend(self.rust_widths(batch, rust));
        widths
    }

    /// Whether the job starts before those that it comes after have ended. A Rust target builds and
    /// lists its tests then, and the run's table keeps its cases back. One with a service or a step
    /// waits, because others would have to give way to what it holds.
    fn starts_early(&self, batch: &Batch, id: &JobId) -> bool {
        let run = &self.work.loaded.config.runs[id.run_name()];
        self.is_rust(id)
            && self.parallel_for(batch)
            && run.resources.is_empty()
            && run.database.is_none()
            && !prepare::needs_steps(&self.work.loaded.config, id)
            && batch.graph.may_prepare(id)
    }

    fn is_rust(&self, id: &JobId) -> bool {
        super::super::is_rust(&self.work.loaded.config.runs[id.run_name()].kind)
    }

    /// The threads that a target which starts now can count on.
    fn kept(&self, batch: &Batch) -> u32 {
        let borrows = self.limits.lends && self.lease.may_borrow();
        kept(batch.width, self.lease.threads(), borrows)
    }

    /// The Rust targets of `ready` that start now, and the threads each names to its tests. How
    /// many cases run at once is the table's to say. Each worker takes memory before its first build,
    /// so there are never more of them than the run has threads.
    fn rust_widths<'i>(
        &self,
        batch: &Batch,
        ready: impl Iterator<Item = &'i JobId>,
    ) -> BTreeMap<JobId, u32> {
        let running = batch.active.keys().filter(|id| self.is_rust(id)).count();
        let kept = self.kept(batch);
        let named = |id: &JobId| {
            let kind = &self.work.loaded.config.runs[id.run_name()].kind;
            (id.clone(), fastgate_run::width::leaf_width(kind).min(kept))
        };
        let more = (batch.width as usize).saturating_sub(running);
        ready.take(more).map(named).collect()
    }

    /// The [`part`] of a Rust target that starts now, beside those that run or still wait.
    fn rust_part(&self, batch: &Batch) -> u32 {
        let left = |id: &&JobId| {
            let state = batch.graph.state(id);
            self.is_rust(id) && matches!(state, Some(State::Ready | State::Submitted))
        };
        let targets = match self.parallel_for(batch) {
            true => batch.graph.nodes().filter(left).count(),
            false => 1,
        };
        part(self.kept(batch), targets)
    }

    /// Keeps what the shared steps made, for the leaves that need them, and gives back their slots.
    fn steps_ended(&self, batch: &mut Batch, done: retry::Done) -> Result<(), Failure> {
        let steps = batch.preparing.take();
        // An error leaves their slots held, because their processes may live on.
        let ((mut prepared, reports, said), after) = done?;
        if let Some((_, run)) = steps {
            batch.suites.end(run.as_str(), None).map_err(fault)?;
        }
        if let Some(note) = &mut prepared.seal.change
            && !batch.spans.is_empty()
        {
            let mask =
                fastgate_run::session::run_redactor(&self.work.loaded.config, self.work.filter);
            fastgate_run::verdict_cache::preparation_note::overlap(
                note,
                batch.spans.keys().map(JobId::run_name),
                &mask,
                "during preparation",
            );
        }
        let mut changed = after
            .unsettled
            .values()
            .filter_map(|found| found.changed.as_deref());
        batch.warnings.extend(changed.next().map(may_not_fit));
        batch.starts.extend(after.starts);
        batch.baseline = after.revisions;
        // The steps do not run again, so nobody compares these looks any more.
        for row in batch.baseline.values_mut().flatten() {
            row.look = None;
        }
        batch.unsettled = after.unsettled;
        batch.steps.extend(reports);
        batch.steps_said = said;
        batch.prepared = Some(prepared);
        batch.after_steps = true;
        Ok(())
    }

    fn observe(&self, batch: &mut Batch, event: WorkerEvent) -> Result<(), Failure> {
        match event {
            WorkerEvent::Capacity => batch.capacity_changed = true,
            WorkerEvent::Prepared(done) => self.steps_ended(batch, *done)?,
            WorkerEvent::Made(recipe) => Self::recipe_ended(batch, &recipe),
            WorkerEvent::Cooked(ended) => Self::recipes_ended(batch, *ended)?,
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
                batch.release_held()?;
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
                            span.reason.word().into();
                    }
                }
                batch.results.insert(id, result);
                self.still_counts(batch)?;
            }
        }
        Ok(())
    }

    /// Ends the run as soon as it ran out of memory under its hard cap, because its launcher then
    /// gives no result of any target. A run inside another one's grant is not judged by that.
    fn still_counts(&self, batch: &Batch) -> Result<(), Failure> {
        let own =
            self.lease.run().as_str() == self.work.run_id || super::super::is_gate(self.lease);
        let ooms = batch.ooms.zip(super::super::cap_ooms(self.lease));
        match ooms.filter(|(before, now)| own && now > before) {
            Some(_) => Err(Diagnostic::error(
                &code::FLOOR_BROKEN,
                "the run ran out of memory under its hard memory cap, so it ended early",
            )
            .into()),
            None => Ok(()),
        }
    }
}

/// The share after `step`, or a fault when the share does not allow it.
fn share(from: TargetShare, step: ShareMove) -> Result<TargetShare, Failure> {
    from.advance(step)
        .map_err(|illegal| fault(illegal.to_string()))
}

/// The targets whose leaves are still ready.
impl Batch {
    /// Lets the tests of each job start whose earlier jobs have all ended.
    fn release_held(&mut self) -> Result<(), Failure> {
        let (graph, active) = (&self.graph, &self.active);
        let free = self.held.extract_if(.., |id| !graph.waits(id));
        for run in free.filter_map(|id| active.get(&id)) {
            self.suites.holds(run.as_str(), false).map_err(fault)?;
        }
        Ok(())
    }
}

fn ready_targets(batch: &Batch) -> Vec<String> {
    let ready = |id: &&JobId| batch.graph.state(id) == Some(State::Ready);
    let left = batch.graph.nodes().filter(ready);
    left.map(|id| id.names().0.to_owned()).collect()
}

impl Batch {
    /// The widths the run's targets and its shared steps hold. A Rust target holds none, because
    /// each of its cases takes a slot of its own.
    fn held(&self) -> Vec<u32> {
        let held = self.shares.values().filter_map(TargetShare::held);
        let steps = self.preparing.as_ref().map(|(width, _)| *width);
        held.chain(steps).collect()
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
