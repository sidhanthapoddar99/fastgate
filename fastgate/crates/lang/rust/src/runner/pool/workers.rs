//! The pool's workers. A dispatcher asks the run for a slot while the target has a case waiting, and
//! starts one worker for each that it gets. A worker whose case ended asks for the next slot
//! itself, and ends when there is none for it now.

use super::queue::Queue;
use super::slots::{Asker, Ended, Launch, TICK};
use super::{Counts, Done, Pool};
use crate::jobs::{CASE_BYTES, JOB_BYTES};
use crate::runner::harness::{Case, Completed};
use crate::runner::{clock, incomplete};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, Result as RunResult, codes::run as code};
use fastgate_exec::process::owned;
use fastgate_schedule::run_table::Next;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::Scope;

/// What a worker runs on the slot it got.
enum Work {
    /// The case whose turn won the slot.
    Case(Launch, Arc<Case>),
    /// The target's doctest call, which runs once.
    Doctests(Launch),
}

impl Work {
    fn launch(&mut self) -> &mut Launch {
        let (Self::Case(launch, _) | Self::Doctests(launch)) = self;
        launch
    }
}

/// The parts of one target's pool that its workers share.
#[derive(Clone, Copy)]
pub(super) struct Desk<'e> {
    pub pool: &'e Pool<'e, 'e>,
    pub queue: &'e Queue<'e, Arc<Case>>,
    pub counts: &'e Counts,
    pub asker: &'e Asker<'e>,
}

/// Asks for slots while the target has work waiting, until none can come or the target's time is
/// up. A target at its cap could not use a slot, so it stands in no line and holds back no other.
pub(super) fn dispatch<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    desk: Desk<'e>,
    send: mpsc::Sender<Done>,
) {
    while !desk.finished() {
        if let Err(why) = crate::runner::remaining(desk.pool.ctx, desk.pool.deadline) {
            desk.fault(*why);
            break;
        }
        if let Some(work) = desk.next() {
            desk.start(scope, work, send.clone());
            continue;
        }
        fastgate_base::trace::record_poll_wakeup();
        // Others hold what it waits for, so the wait is no part of the target's own time.
        if desk.wants() {
            clock::wait(TICK);
        } else {
            std::thread::sleep(TICK);
        }
    }
    desk.rest();
}

impl<'e> Desk<'e> {
    /// Whether a case or the doctest call could start now, were a slot free for it.
    fn wants(&self) -> bool {
        self.queue.has_waiting() || self.doctests_wait()
    }

    /// Whether the doctest call waits for a slot. Once the last case ended there is nothing to run
    /// it beside, and it goes faster after the cases, on all of the target's threads.
    fn doctests_wait(&self) -> bool {
        self.counts.doctests.load(Ordering::Acquire) && self.queue.has_cases()
    }

    /// Whether nothing waits for a slot and nothing more can come.
    fn finished(&self) -> bool {
        self.queue.finished() && !self.doctests_wait()
    }

    /// The next piece of work with the slot it runs on, if there is both now.
    fn next(&self) -> Option<Work> {
        if !self.wants() {
            self.rest();
            return None;
        }
        self.ask().unwrap_or_else(|why| {
            self.fault(*incomplete(self.pool.ctx, why));
            None
        })
    }

    /// The doctest call goes first, once it may run beside the cases. It takes more memory than a
    /// case, so a case still starts where the call does not fit. The slot and the case are one
    /// choice.
    fn ask(&self) -> Result<Option<Work>, String> {
        let choice = self.queue.choose();
        let job = self.doctests_wait().then_some(JOB_BYTES);
        let (next, each, ready) = match (choice.next(), job) {
            (Some((next, ready)), _) => (next, CASE_BYTES, ready),
            (None, Some(job)) => (Next::Doctest, job, 1),
            (None, None) => return Ok(None),
        };
        let Some(launch) = self.asker.launch(next, each, job, ready)? else {
            return Ok(None);
        };
        if launch.is_job() && self.counts.doctests.swap(false, Ordering::AcqRel) {
            return Ok(Some(Work::Doctests(launch)));
        }
        if let Some(case) = choice.claim() {
            return Ok(Some(Work::Case(launch, case)));
        }
        launch.end(Ended::NotStarted)?;
        Ok(None)
    }

    fn rest(&self) {
        if let Err(why) = self.asker.rest() {
            self.fault(*incomplete(self.pool.ctx, why));
        }
    }

    /// Stops the target's cases, with `why` as its fault when nothing stopped them before.
    fn fault(&self, why: Diagnostic) {
        if self.queue.stop() {
            lock(&self.counts.faults).push(why);
        }
    }

    /// Starts a worker with `work`. When its thread cannot start, the slot goes back.
    fn start<'s>(self, scope: &'s Scope<'s, 'e>, mut work: Work, send: mpsc::Sender<Done>)
    where
        'e: 's,
    {
        work.launch().pass();
        let given = Arc::new(Mutex::new(Some(work)));
        let taken = Arc::clone(&given);
        let started = std::thread::Builder::new()
            .name("rust-case".into())
            .spawn_scoped(scope, move || {
                let mut work = lock(&taken).take();
                work.iter_mut().for_each(|work| work.launch().taken());
                self.work(work, &send);
            });
        if let Err(error) = started {
            match lock(&given).take() {
                Some(Work::Case(launch, case)) => {
                    self.unused(launch);
                    self.queue.ended(&case.id);
                }
                Some(Work::Doctests(launch)) => self.unused(launch),
                None => {}
            }
            let why = format!("could not start a Rust case worker: {error}");
            self.fault(Diagnostic::error(&code::CANNOT_START, why));
        }
    }

    /// Runs `next`, and then what the target gets a slot for, until there is none for it now.
    fn work(&self, mut next: Option<Work>, send: &mpsc::Sender<Done>) {
        let _runs = clock::running();
        while let Some(work) = next {
            let goes_on = match work {
                Work::Doctests(launch) => self.doctests(launch),
                Work::Case(launch, case) => self.case(&case, launch, send),
            };
            next = if goes_on { self.next() } else { None };
        }
        // The dispatcher may have left before this worker's last ask put the target in line.
        if self.finished() {
            self.rest();
        }
    }

    /// Runs the target's doctest call, which a stop of the cases ends too.
    fn doctests(&self, launch: Launch) -> bool {
        let Some(doctests) = self.pool.doctests else {
            self.unused(launch);
            return true;
        };
        self.counts.starts(&launch);
        // Stop an untimed try when the last case ends. Compared with running the
        // full-width call after the cases, we risk only one slot while they run.
        let stop = || {
            if doctests.alone.is_none() {
                !self.queue.has_cases()
            } else {
                self.queue.stopped()
            }
        };
        let fault = doctests.run(launch, &stop);
        let whole = fault.is_none();
        if let Some(why) = fault {
            lock(&self.counts.faults).push(why);
            self.queue.stop();
        }
        whole
    }

    /// Runs a claimed case. `false` when the worker must stop.
    fn case(&self, case: &Case, launch: Launch, send: &mpsc::Sender<Done>) -> bool {
        let goes_on = self.one(case, launch, send);
        self.queue.ended(&case.id);
        goes_on
    }

    /// Gives back a slot nothing started on. A return that fails stops the run.
    fn unused(&self, launch: Launch) {
        if let Err(why) = launch.end(Ended::NotStarted) {
            self.fault(*incomplete(self.pool.ctx, why));
        }
    }

    /// Runs one claimed case and sends its result. `false` when the worker must stop.
    fn one(&self, case: &Case, launch: Launch, send: &mpsc::Sender<Done>) -> bool {
        let queue = self.queue;
        let done = match self.counting(case, launch) {
            Ok(Some(done)) => done,
            Ok(None) => return false,
            Err(why) => {
                stopped(queue, send, *why);
                return false;
            }
        };
        let first = self.pool.fail_fast && done.failed() && queue.stop();
        if owned::launches_blocked() {
            queue.stop();
        }
        if send.send((done, first)).is_err() {
            queue.stop();
            return false;
        }
        true
    }

    /// Runs `case`, which holds `launch` until its process is shown gone. An error stops the target's
    /// cases.
    pub(super) fn ran(&self, case: &Case, launch: Launch) -> RunResult<(Completed, bool)> {
        let pool = self.pool;
        let (ctx, deadline) = (pool.ctx, pool.deadline);
        self.counts.ran.fetch_add(1, Ordering::AcqRel);
        self.counts.starts(&launch);
        // A case stopped before its launch started nothing, so its slot goes back.
        let unstarted = |launch: Launch, why: Diagnostic| match launch.end(Ended::NotStarted) {
            Ok(()) => Err(why.boxed()),
            Err(kept) => Err(incomplete(ctx, kept)),
        };
        if clock::now() >= deadline {
            let why = crate::runner::remaining(ctx, deadline).expect_err("expired target deadline");
            return unstarted(launch, *why);
        }
        if let Err(why) = ctx.launcher.room_for_case() {
            return unstarted(launch, *why);
        }
        if launch.is_extra()
            && let Some(extra) = pool.extra
        {
            self.counts
                .first_extra
                .call_once(|| extra(ctx.whole_target()));
        }
        let when = (deadline, launch.is_guest());
        let run = || case.run(ctx, when);
        let (done, ended) = catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| {
            owned::block_launches();
            let why = "a Rust case launcher stopped unexpectedly";
            let done = Completed::fault(Diagnostic::error(&code::INTERRUPTED, why));
            (done, Ended::Unknown(why.into()))
        });
        let overlap = launch
            .finish(ended, done.may_clash())
            .map_err(|why| incomplete(ctx, why))?;
        Ok((done, overlap))
    }
}

/// Stops the queue with `why` as its fault, sent once whichever worker stops it first.
fn stopped(queue: &Queue<'_, Arc<Case>>, send: &mpsc::Sender<Done>, why: Diagnostic) {
    if queue.stop() {
        let _ = send.send((Completed::fault(why), false));
    }
}
