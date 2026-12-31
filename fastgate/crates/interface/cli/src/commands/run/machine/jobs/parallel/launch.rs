//! Start one worker process for a leaf, and wait for it under the run's stop: its start is refused
//! once the run stopped, and it is stopped when the run stops. Every worker runs in a tree of its
//! own, so its kill and the proof that it retired reach only it.

use super::{
    Channel, Command, Driver, Failed, Failure, ObservedExit, ObservedRun, Recipe, Retired,
    RunRecipe, Settled, SharedRecipe, TargetJob, WorkerEvent, WorkerPlan, capture_fault, code,
    fault, locks, output_fault,
};
use crate::frame::events::seen::Seen;
use crate::frame::worker::{LeafWork, rust_scope_digest};
use fastgate_base::sync::lock;
use fastgate_diag::Diagnostic;
use fastgate_diag::room::Room;
use fastgate_exec::process::capture::Sink;
use fastgate_exec::process::room::Told;
use fastgate_queue::run_table::Turns;
use fastgate_workspace::config::{JobId, RunKind};
use std::fs::File;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

/// How a started worker ended, with the report file it wrote.
pub(super) struct Launched {
    pub(super) exit: Result<ObservedExit, Failed>,
    pub(super) report: File,
    /// Whether the worker's own program was seen running.
    pub(super) verified_exec: bool,
    /// How long its start waited until the machine had room for it.
    pub(super) waited: Option<Room>,
}

pub(super) type Serve<'a> =
    dyn Fn(fastgate_run::session::SharedRequest, fastgate_link::events::request::Reply) + Sync + 'a;

/// What a worker run reports to: the run's events, and whether the run stopped it.
pub(super) struct Watch<'a> {
    pub(super) demand: Option<(Mutex<Option<super::services::Demand>>, &'a Serve<'a>)>,
    pub(super) send: &'a mpsc::Sender<WorkerEvent>,
    pub(super) abort: &'a AtomicBool,
    pub(super) unretired: &'a std::cell::Cell<Option<String>>,
    /// The run's memory table, once it is open. A refusal written there stops every start that has
    /// not begun, up to the last look under admission.
    pub(super) table: Option<Turns>,
}

impl Driver<'_, '_> {
    pub(super) fn run_leaf(
        &self,
        id: &JobId,
        (job, leaf): (&TargetJob, LeafWork),
        watch: &Watch<'_>,
    ) -> Result<Settled, Failure> {
        let Launched {
            exit,
            report,
            verified_exec,
            waited,
        } = self.launch(id, (job, leaf), watch)?;
        match exit {
            Ok(ObservedExit::Exited(Some(exit))) => self
                .packet(job, report, u8::try_from(exit).map_err(output_fault)?)
                .map(|mut packet| {
                    if let Some(peak) = packet
                        .worker
                        .document
                        .pointer("/targets/0/peak_bytes")
                        .and_then(|v| v.as_u64())
                        && let Some(client) = lock(&self.forward).as_mut()
                    {
                        client.leaf(job, None, Some(peak));
                    }
                    let row = packet.worker.document.pointer_mut("/targets/0");
                    crate::runview::waited::add(row, waited);
                    Settled::Judged(Box::new(packet))
                }),
            Ok(ObservedExit::Exited(None)) if self.stop_for(&job.run) => {
                Ok(Settled::Stopped(self.stopped_by()))
            }
            Ok(ObservedExit::Stopped) if verified_exec => Ok(Settled::Stopped(self.stopped_by())),
            Ok(ObservedExit::Stopped) => Ok(Settled::NotRun(self.stopped_by())),
            Err(Failed::Refused(diag)) if diag.code.id == code::CANCELLED.id => {
                Ok(Settled::NotRun(diag.cause))
            }
            Err(Failed::NoRoom(diag)) => Ok(Settled::Expired(diag.cause)),
            Err(Failed::Timeout(_)) => {
                Ok(Settled::Expired("the worker start deadline expired".into()))
            }
            Err(error) => Err(capture_fault(error)),
            Ok(ObservedExit::Exited(None)) => Err(fault("the worker supplied no observed exit")),
        }
    }

    /// Starts `job`'s worker for the leaf `id` and waits for it. A failed case may make the leaf the
    /// run's fail-fast trigger.
    fn launch(
        &self,
        id: &JobId,
        (job, mut leaf): (&TargetJob, LeafWork),
        watch: &Watch<'_>,
    ) -> Result<Launched, Failure> {
        if leaf.gate_run_began_ms.is_none() {
            leaf.rust_scope_digest =
                rust_scope_digest(self.work.picked.rust_scopes.get(job.leaf()));
        }
        let plan = WorkerPlan::Target {
            job: Box::new(job.clone()),
            leaf: Box::new(leaf),
        };
        let recipe = match self.recipe.get_or_init(|| {
            if plan.of_gate() {
                RunRecipe::Whole(Recipe::new(
                    self.work.loaded,
                    self.limits,
                    &self.work.picked.rust_scopes,
                ))
            } else {
                RunRecipe::Shared(SharedRecipe::new(self.work.loaded, self.limits))
            }
        }) {
            RunRecipe::Whole(recipe) => *recipe,
            RunRecipe::Shared(shared) => {
                shared.for_job(self.work.loaded, job, &self.work.picked.rust_scopes)
            }
        };
        let report = recipe
            .bind(&plan)
            .and_then(|recipe| recipe.report(c"fastgate-job-report"))
            .map_err(output_fault)?
            .into_file();
        let mut channel = self.channel(job, id, watch.send)?;
        let worker = self
            .work
            .worker_args(self.lease, &plan, Some(channel.address()))
            .map_err(output_fault)?;
        let mut command = Command::new(&worker.words[0]);
        command.args(&worker.words[1..]);
        // A start that waits for resources ends as soon as the run stops, and the start is
        // asked once more under admission, just before the worker begins.
        let (abort, table) = (watch.abort, watch.table.as_ref());
        let waited = Mutex::new(None);
        let tell = |told: Told<'_>| {
            if let Told::Over(room) = told {
                *lock(&waited) = Some(room.clone());
            }
            if let Some(seen) = Seen::told(told, job.target.clone(), job.part.clone()) {
                self.publish(Some(&job.run), seen);
            }
        };
        let check = self
            .lease
            .work_check_telling(|| self.refuses_start(job, abort, table), tell);
        let stopped = || {
            let why = "the worker was stopped before starting";
            Diagnostic::error(&code::CANCELLED, why).boxed()
        };
        let check = |phase, deadline, authorize: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
            check(phase, deadline, &mut || {
                if self.refuses_start(job, abort, table) {
                    return Err(stopped());
                }
                authorize()
            })
        };
        let mut birth = None;
        let mut verified_exec = false;
        fastgate_base::trace::record_worker_process();
        let mut bound = None;
        let mut observe = |pid, read: &mut dyn FnMut(u32, u64)| {
            if let Some(pid) = pid {
                verified_exec = true;
                if birth.is_none() {
                    birth = fastgate_link::birth_of(pid);
                    if let Some(tick) = birth
                        && let Some(client) = lock(&self.forward).as_mut()
                    {
                        client.leaf(job, Some((pid, tick)), None);
                    }
                    self.probe(id, birth, pid, watch.send);
                }
                if let Some(tick) = birth {
                    read(pid, tick);
                    if let Some((demand, serve)) = &watch.demand {
                        let mut pending = lock(demand);
                        if let Some(reply) =
                            pending.as_ref().and_then(|d| d.listener.accept(pid, tick))
                            && let Some(d) = pending.take()
                        {
                            bound = Some(d.request.clone());
                            serve(d.request, reply);
                        }
                    }
                }
            }
            // An interrupt stops the running workers too, so the run settles them as stopped.
            // Only a leaf whose worker was seen running counts as stopped.
            // The dispatcher may be retiring an unrelated service. Keep
            // observing this client's own services on its supervisor thread.
            let stop = watch.abort.load(Ordering::Acquire)
                || self.stop_for(&job.run)
                || bound
                    .as_ref()
                    .is_some_and(fastgate_run::session::SharedRequest::lost);
            if stop && verified_exec {
                let _ = watch.send.send(WorkerEvent::Stopping(id.clone()));
            }
            stop
        };
        let out = report.try_clone().map_err(output_fault)?;
        let limit = self.work.loaded.config.runs[job.leaf()].timeout;
        let sink = Sink::Report {
            file: out,
            seal: fastgate_link::report::SEAL,
        };
        let run = channel.follow(|read| {
            let mut look = |pid| observe(pid, read);
            self.capture
                .run_redirected_observed(&command, limit, sink, &check, &mut look)
        });
        watch.unretired.set(strand_reason(&run));
        let exit = match run.exit {
            // The interrupt gave it up while systemd had not placed it yet.
            Err(Failed::Start(_)) if self.interrupt.requested() => Err(Failed::Refused(stopped())),
            exit => exit,
        };
        Ok(Launched {
            exit,
            report,
            verified_exec,
            waited: lock(&waited).take(),
        })
    }

    /// The live channel of `job`'s worker. A failed case of the leaf `id` may stop the run.
    fn channel<'s>(
        &'s self,
        job: &'s TargetJob,
        id: &'s JobId,
        send: &'s mpsc::Sender<WorkerEvent>,
    ) -> Result<Channel<'s>, Failure> {
        let publish = |seen| self.publish(Some(&job.run), seen);
        let fail = move || {
            if self.work.fail_fast && self.trigger(&job.run) {
                let _ = send.send(WorkerEvent::CaseFailed(id.clone(), job.run.clone()));
            }
        };
        Channel::local(
            fastgate_link::Link::host(),
            job.run.as_str(),
            vec![job.target.clone()],
            job.part.clone(),
            publish,
            fail,
        )
        .map_err(output_fault)
    }

    /// Whether `job`'s worker may not start: the run was interrupted or aborted, another job
    /// stopped it, or the run's table refused further work. A table that cannot be read refuses
    /// too, because memory it may hold for live processes is not known.
    fn refuses_start(&self, job: &TargetJob, abort: &AtomicBool, table: Option<&Turns>) -> bool {
        let stopped = || {
            let stop = lock(&self.stop);
            self.interrupt.requested()
                || abort.load(Ordering::Acquire)
                || stop.as_ref().is_some_and(|trigger| trigger != &job.run)
        };
        // The table is read with the stop's lock released, so a stop never waits for the read.
        stopped() || table.is_some_and(|table| !matches!(table.refusal(), Ok(None))) || stopped()
    }

    /// Sends the lock probe of a command leaf's worker, born at `birth` as `pid`.
    fn probe(&self, id: &JobId, birth: Option<u64>, pid: u32, send: &mpsc::Sender<WorkerEvent>) {
        let Some(tick) = birth else { return };
        let command = matches!(
            self.work.loaded.config.runs[id.run_name()].kind,
            RunKind::Command { .. }
        );
        if command && let Some(probe) = locks::Probe::new(&self.capture, pid, tick) {
            let _ = send.send(WorkerEvent::Command(id.clone(), probe));
        }
    }
}

/// Why a leaf's capture left its tree not shown retired, when it did: only an incomplete capture
/// that returned before its retirement proof. One that failed after the proof, on an unread
/// stream or bytes that are not text, returns its width as usual.
pub(super) fn strand_reason(run: &ObservedRun) -> Option<String> {
    match (&run.exit, run.retired) {
        (Err(Failed::Incomplete(why)), Retired::Unproved) => Some(why.clone()),
        _ => None,
    }
}
