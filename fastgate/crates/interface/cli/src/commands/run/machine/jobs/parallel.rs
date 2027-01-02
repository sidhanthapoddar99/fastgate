//! Dispatch the ready graph using the enclosing lease's CPU width.

mod charge;
mod flags;
mod launch;
mod order;
mod recipes;
mod report;
mod reused;
mod services;
mod turns;

use super::super::builds;
use super::super::idle::{During, Looks};
use super::pieces::Counts;
use super::{
    Channel, Command, Driver, Failed, Failure, ObservedExit, ObservedRun, Recipe, Retired,
    RunRecipe, SharedRecipe, TargetJob, WorkerPlan, capture_fault, code, fault, output_fault,
    reports,
};
use crate::commands::recipes::Due;
use crate::commands::run::Stands;
use crate::frame::LogDirectory;
use crate::frame::worker::{BuildFolder, Coordinator, LeafWork, Starts};
use fastgate_base::RunId;
use fastgate_base::wait_for::WaitFor;
use fastgate_diag::Diagnostic;
use fastgate_exec::process::capture::locks;
use fastgate_queue::run_table::Suite;
use fastgate_run::session::{
    StopReason,
    graph::{Completion, Graph, Observation, State},
    resource_order::Stop,
};
use fastgate_run::verdict_cache::Waited;
use fastgate_run::width::{Load, Ready};
use fastgate_schedule::run_table::{Allowance, Lack};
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
                    && (has_error(packet, fastgate_diag::codes::run::STEP_FAILED.id)
                        || (!packet.has_target()
                            && has_error(
                                packet,
                                fastgate_diag::codes::lint::INPUT_CHANGED.id,
                            ))) =>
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

fn has_error(packet: &reports::Packet, code_id: &str) -> bool {
    packet.worker.document["diagnostics"]
        .as_array()
        .is_some_and(|rows| {
            rows.iter()
                .any(|row| row["code"] == code_id && row["severity"] == "error")
        })
}

#[cfg(test)]
#[test]
fn a_warning_beside_another_error_stays_unjudged() {
    let make = |diagnostics: serde_json::Value| {
        Settled::Judged(Box::new(reports::Packet {
            worker: crate::frame::emit::JobPacket {
                document: serde_json::json!({ "diagnostics": diagnostics }),
                ..Default::default()
            },
            exit: 3,
            bytes: 0,
            timing: None,
            untimed: Vec::new(),
        }))
    };
    let warned = make(serde_json::json!([
        { "code": "FG9013", "severity": "warning" },
        { "code": "FG6024", "severity": "error" },
    ]));
    assert_eq!(warned.completion(), Completion::Unjudged);
    let refused = make(serde_json::json!([
        { "code": "FG9013", "severity": "error" },
    ]));
    assert_eq!(refused.completion(), Completion::Blocked);
}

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
    /// The reports of the recipes that ran.
    steps: Vec<Value>,
    /// The leaves that wait for recipes, which run beside the others.
    recipes: recipes::Awaited,
    /// The leaves whose workers run.
    active: BTreeMap<JobId, RunId>,
    /// What each leaf that could start waited for when leaves last started.
    waits: BTreeMap<JobId, WaitFor>,
    /// The slots and the memory of the run's suites, beside its Rust builds and cases.
    suites: super::suites::Suites,
    /// The targets that take turns, because they build in one folder.
    turns: turns::Turns,
    /// Each leaf's place in the run's order, from 1. The recipes go before them all.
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
    /// From where each leaf that may store a pass starts: the look before the first worker or, for
    /// one that waited for a recipe, the look after it.
    starts: Starts,
    /// Where every worker's Cargo builds go.
    builds: BuildFolder,
    /// The memory that the run's builds and test processes share, once it is known.
    allowance: Option<Allowance>,
    /// How often the run had met its hard memory cap before its first worker.
    ooms: Option<u64>,
    /// What the run warns about its RAM build folder.
    warnings: Vec<Diagnostic>,
    counts: Counts,
}

/// The leaves that start now, each with its run and its threads.
type Funded = BTreeMap<JobId, (RunId, u32)>;

enum WorkerEvent {
    Capacity,
    Command(JobId, locks::Probe),
    Stopping(JobId),
    CaseFailed(JobId, RunId),
    /// A leaf's result, and why its processes could not be shown retired when they could not.
    Finished(JobId, RunId, Settled, Option<String>),
    /// A recipe ended, or it stays as it is.
    Made(String),
    /// All recipes ended.
    Cooked(Box<recipes::Cooked>),
}

/// Why a leaf starts only now. One that could have started before says what it `waited` for then,
/// also when it is the first to start after what it had to wait for: `begins` says whether that is
/// the run's setup or a recipe.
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

/// The part of the run's `threads` for the cases of each of `targets` Rust targets. A case may call
/// Cargo itself, and those of every target may do so at once.
fn threads_per_rust_target(threads: u32, targets: usize) -> u32 {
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

impl Driver<'_, '_> {
    /// Whether the run may ask the queue for more, or give some back.
    fn owns_grant(&self) -> bool {
        let plan = self.ctx.run_worker.as_ref();
        super::super::owns_grant(self.lease, plan, self.work.run_id)
    }

    /// Limits used for live growth and lending; leaves `self.limits` intact for worker recipes.
    fn growth_limits(&self) -> fastgate_schedule::Limits {
        let plan = self.ctx.run_worker.as_ref();
        super::super::growth_limits(self.lease, plan, *self.limits)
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
            recipes: Default::default(),
            active: BTreeMap::new(),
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
            starts: Starts::new(),
            builds: BuildFolder::Disk("no workload started".into()),
            allowance: None,
            ooms: super::super::cap_ooms(self.lease),
            warnings: Vec::new(),
            counts: Counts::default(),
        };
        let due = self.begin_recipes(&mut batch, &dir)?;
        self.settle_reused(&mut batch, &dir)?;
        batch.services = self.services(&batch.graph)?;
        self.command_flags(&batch);
        self.times(&mut batch);
        if !batch.counts.times.is_empty() {
            batch
                .graph
                .longest_first(|id| batch.counts.times.get(id.names().0).map(|hint| hint.wall));
        }
        batch.places = batch.graph.nodes().cloned().zip(1..).collect();
        batch.turns = self.turns(&batch.graph);
        let selection = self.work.selection;
        let copies = super::super::shared_copies(self.lease, self.work.loaded, selection);
        let allowance = super::super::allowance(self.lease, copies);
        let (folder, claimed) = self.place_builds(&mut batch, allowance);
        batch.builds = folder;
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
        let growth = self.growth_limits();
        let limits = self.owns_grant().then_some(&growth);
        let table = || batch.suites.table();
        let looks = Looks::new((self.lease, limits), self.work, targets, table);
        let (send, receive) = mpsc::channel();
        let wake = send.clone();
        let driven = looks.during(
            || {
                let _ = wake.send(WorkerEvent::Capacity);
            },
            || self.drive(&mut batch, &dir, due, (send, receive)),
        );
        let safe = batch.active.is_empty() && !batch.suites.unproved();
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
        if safe && fastgate_diag::exit_code(&batch.warnings) == 0 {
            self.publish_retired(&mut batch, &dir);
        }
        if !batch.interrupted
            && let Some(cache) = &claimed
        {
            let passed = batch.built_in_ram();
            batch
                .warnings
                .extend(builds::settle(self.lease, cache, passed));
        }
        let outcome = report::render_selection(self, &dir, &mut batch)?;
        Ok(builds::account(
            outcome,
            claimed.as_ref(),
            Some(&batch.builds),
        ))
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
    fn place_builds(&self, batch: &mut Batch, allowance: Allowance) -> builds::Placed {
        let left = ready_targets(batch);
        let (home, plan) = (self.home.root(), self.ctx.run_worker.as_ref());
        let checkout = (self.work.loaded, self.work.checkout);
        let capacity = builds::Capacity::beside(allowance, batch.width);
        builds::place(
            self.lease,
            plan,
            home,
            checkout,
            &left,
            (capacity, self.growth_limits()),
        )
    }

    fn drive(
        &self,
        batch: &mut Batch,
        dir: &fastgate_base::fs::claimed::Claimed,
        due: Option<Due>,
        (send, receive): (mpsc::Sender<WorkerEvent>, mpsc::Receiver<WorkerEvent>),
    ) -> Result<(), Failure> {
        let logs = LogDirectory(dir.identity());
        let mut saved = None;
        let mut next_sample = Instant::now() + locks::INTERVAL;
        let abort = AtomicBool::new(false);
        let mut charge = charge::Charge::new(self, send.clone());
        batch.most = charge.most(batch.width);
        let result = thread::scope(|scope| {
            let result = (|| {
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
                        batch.suites.look().map_err(fault)?;
                        let ready = self.may_start(batch);
                        charge.update(self, batch, &ready)?;
                        self.start_ready(batch, ready, logs, |id, job, demand, table| {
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
                    if batch.active.is_empty() && !batch.recipes.cooking() {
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
        candidates: Vec<JobId>,
        logs: LogDirectory,
        mut launch: impl FnMut(
            JobId,
            (TargetJob, LeafWork),
            Option<services::Demand>,
            Option<fastgate_queue::run_table::Turns>,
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
        let ready = self.fund(batch, candidates)?;
        // A refusal written while the wave took its memory stops the whole wave, and what it took
        // goes back: no leaf of it starts, a Rust one included.
        if batch.suites.closed().map_err(fault)? {
            for (run, _) in ready.values() {
                batch.suites.end(run.as_str(), None).map_err(fault)?;
            }
            return Ok(());
        }
        // All pending leaves compete in the first plan. Later waves waited for a recipe, for width,
        // or for the single supervisor on a host without parallel retirement.
        let first = batch.spans.is_empty();
        let left = self.waits(batch, &ready);
        let waited = std::mem::replace(&mut batch.waits, left);
        let late = batch.recipes.take_waiting(ready.keys());
        let why = |id: &JobId| {
            let begins = match late.contains(id) {
                true => Some(WaitFor::Step),
                false => first.then_some(WaitFor::Setup),
            };
            reason(begins, waited.get(id).copied(), self.parallel)
        };
        let beside = match self.parallel {
            true => recipes::beside(&config.recipes, batch),
            false => BTreeSet::new(),
        };
        let early: BTreeSet<_> = ready
            .keys()
            .filter(|id| batch.graph.waits(id))
            .cloned()
            .collect();
        let result = batch.graph.submit_ready_where(
            |id| ready.contains_key(id),
            |id| {
                let (run, threads) = ready[id].clone();
                let seals = batch
                    .handoff
                    .as_ref()
                    .map(|files| {
                        files.seals_for(
                            reused::accepts_handoff(config, id),
                            first && !late.contains(id),
                        )
                    })
                    .unwrap_or_default();
                let (shared, demand) = self.demand(&mut batch.services, id)?;
                let job = self.job(id, (run.clone(), threads), (&batch.builds, allowance, logs))?;
                let leaf = LeafWork {
                    shared,
                    waited: batch.waited.clone(),
                    beside: beside.clone(),
                    build: super::super::is_rust(&config.runs[id.run_name()].kind).then_some(
                        crate::frame::worker::BuildShare {
                            threads: batch.most,
                            part: rust_part,
                            place: batch.places[id],
                        },
                    ),
                    sample: batch.sampled.contains(id.run_name()),
                    shared_metadata: seals.shared_metadata,
                    before_handoff: seals.before_handoff,
                    watch_listing: seals.watch_listing,
                    start: batch.starts.get(id.run_name()).cloned(),
                    shares_passes: !batch.starts.is_empty(),
                    retryable: self
                        .ctx
                        .run_worker
                        .as_ref()
                        .is_some_and(WorkerPlan::retryable),
                    gate_run_began_ms: (self.ctx.run_worker.as_ref())
                        .and_then(|plan| plan.gate_run_began_ms(self.work.started)),
                    rust_scope_digest: None,
                };
                if let Some(build) = &leaf.build {
                    let told = batch.suites.starts(run.as_str(), build.place);
                    told.map_err(fault)?;
                    if early.contains(id) {
                        batch.suites.holds(run.as_str(), true).map_err(fault)?;
                        batch.held.insert(id.clone());
                    }
                }
                let launched = launch(id.clone(), (job, leaf), demand, batch.suites.table());
                if launched.is_err() {
                    // Nothing ran on what it got.
                    batch.suites.end(run.as_str(), None).map_err(fault)?;
                }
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

    /// The leaves that start now. A Rust target starts at once and is told how many cases it may run
    /// at a time, because its builds and cases take their room themselves. Any other leaf asks the
    /// run's table for its threads and its memory, and starts once it has both.
    fn fund(&self, batch: &mut Batch, candidates: Vec<JobId>) -> Result<Funded, Failure> {
        let ready = candidates.into_iter();
        let (mut rust, suites): (Vec<_>, Vec<_>) = ready.partition(|id| self.is_rust(id));
        // A place of a worker goes first to a target that can run its tests.
        rust.sort_by_key(|id| batch.graph.waits(id));
        let rust = self.rust_widths(batch, rust.iter()).into_iter();
        let rust = rust.map(|(id, threads)| (id, (RunId::generate(), threads)));
        let mut funded: Funded = rust.collect();
        funded.extend(self.fund_suites(batch, &suites)?);
        Ok(funded)
    }

    /// Each of `suites` asks in the run's order, so of two that fit only one at a time the first gets
    /// the room. Behind one that waits only those ask that end before its room comes free.
    fn fund_suites(&self, batch: &mut Batch, suites: &[JobId]) -> Result<Funded, Failure> {
        let ready: Vec<_> = suites.iter().map(|id| self.known(batch, id)).collect();
        // The tests of a target that comes after another one need no thread yet.
        let by_test = |id: &JobId| self.parallel && self.is_rust(id) && !batch.graph.waits(id);
        let load = Load::of(batch.width, &order::held(batch, by_test), &ready);
        let gone = batch.suites.leave(|id| suites.contains(id));
        gone.map_err(fault)?;
        let window = std::cell::OnceCell::new();
        let (mut funded, mut wave, mut waits) = (Funded::new(), Vec::new(), false);
        for (at, (id, leaf)) in suites.iter().zip(&ready).enumerate() {
            let passes = order::passes(batch, (id, wave.first().copied()), &window);
            if waits && !passes {
                batch.suites.leave(|other| other != id).map_err(fault)?;
                continue;
            }
            // Leaves come longest first, so the last one that started frees its threads first.
            let beside = wave.last().copied();
            let ends = |times| order::ends_first(batch, (id, beside), times, &window);
            let free = load.free(batch.suites.held());
            let slots = load.number(leaf, &ready[at + 1..], free, ends);
            if slots > free && slots <= free + load.kept() {
                batch.suites.leave(|other| other != id).map_err(fault)?;
                waits = true;
                continue;
            }
            match self.ask(batch, id, (slots, passes))? {
                Some(got) => {
                    wave.push(id);
                    funded.insert(id.clone(), got);
                }
                None => waits = true,
            }
        }
        Ok(funded)
    }

    /// The suite `id`, with what its earlier runs say of it.
    fn known(&self, batch: &Batch, id: &JobId) -> Ready<'_> {
        let kind = &self.work.loaded.config.runs[id.run_name()].kind;
        Ready {
            kind,
            work: order::work(&batch.counts.times, id),
            at_least: order::takes_more(id, kind),
            cases: order::cases(batch, id),
        }
    }

    /// The run and the threads of the suite `id`, or `None` while it stands in the table's line. It
    /// gets fewer `slots` than it asks for only when the run has fewer by then.
    fn ask(
        &self,
        batch: &mut Batch,
        id: &JobId,
        (slots, passes): (u32, bool),
    ) -> Result<Option<(RunId, u32)>, Failure> {
        let run = &self.work.loaded.config.runs[id.run_name()];
        let suite = Suite {
            place: batch.places[id],
            slots,
            processes: self.processes(id.run_name(), slots),
            each: crate::languages::case_bytes(run),
            passes,
        };
        batch.suites.start(id, suite).map_err(fault)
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
    fn waits(&self, batch: &Batch, started: &Funded) -> BTreeMap<JobId, WaitFor> {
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
                && !batch.recipes.holds(id)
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

    /// How many processes the suite `name` starts on `threads` threads.
    fn processes(&self, name: &str, threads: u32) -> u32 {
        let suite = self.work.loaded.config.runs[name].kind.suite();
        super::suites::processes(
            threads,
            suite.and_then(|suite| suite.fixed_processes()),
            suite.is_some_and(|suite| suite.runs_controller()),
        )
    }

    /// The ready leaves that nothing but threads and memory keeps from starting, in the run's order.
    fn may_start(&self, batch: &Batch) -> Vec<JobId> {
        let allowed = batch.services.ready();
        let mut taken = batch.turns.taken(batch.active.keys());
        let ready = batch
            .graph
            .nodes()
            .filter(|id| batch.graph.state(id) == Some(State::Ready))
            .filter(|id| !batch.recipes.holds(id))
            .filter(|id| !batch.graph.waits(id) || self.starts_early(batch, id))
            .filter(|id| batch.services.allows(id, &allowed))
            .filter(|id| batch.turns.take(id, &mut taken));
        // Where nothing runs side by side, the next one waits for all that runs.
        let most = match self.parallel {
            true => usize::MAX,
            false => usize::from(batch.active.is_empty() && !batch.recipes.cooking()),
        };
        ready.take(most).cloned().collect()
    }

    /// Whether the job starts before those that it comes after have ended. A Rust target builds and
    /// lists its tests then, and the run's table keeps its cases back. One with a service waits,
    /// because others would have to give way to what it holds.
    fn starts_early(&self, batch: &Batch, id: &JobId) -> bool {
        let run = &self.work.loaded.config.runs[id.run_name()];
        self.is_rust(id) && self.parallel && run.resources.is_empty() && batch.graph.may_prepare(id)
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

    /// The share of a Rust target that starts now, beside those that run or still wait.
    fn rust_part(&self, batch: &Batch) -> u32 {
        let left = |id: &&JobId| {
            let state = batch.graph.state(id);
            self.is_rust(id) && matches!(state, Some(State::Ready | State::Submitted))
        };
        let targets = match self.parallel {
            true => batch.graph.nodes().filter(left).count(),
            false => 1,
        };
        threads_per_rust_target(self.kept(batch), targets)
    }

    fn observe(&self, batch: &mut Batch, event: WorkerEvent) -> Result<(), Failure> {
        match event {
            WorkerEvent::Capacity => batch.capacity_changed = true,
            WorkerEvent::Made(recipe) => batch.recipes.ended(&recipe),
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
                self.note_borrower(batch, &id, &result);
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

/// The targets whose leaves are still ready.
fn ready_targets(batch: &Batch) -> Vec<String> {
    let ready = |id: &&JobId| batch.graph.state(id) == Some(State::Ready);
    let left = batch.graph.nodes().filter(ready);
    left.map(|id| id.names().0.to_owned()).collect()
}

impl Batch {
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
            Some(_) => Err(fault(format!("there is no receipt for {id:?}"))),
        }
    }
}
