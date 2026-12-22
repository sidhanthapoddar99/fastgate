//! The pool's workers. A dispatcher asks the run for a slot while the target has a case waiting, and
//! starts one worker for each that it gets. A worker whose case ended asks for the next slot
//! itself, and ends when there is none for it now.

use super::queue::Queue;
use super::quiet::Active;
use super::slots::{Asker, Ended, Launch, TICK};
use super::{Counts, Msg, Pool};
use crate::builds::turn::{Next, Takes};
use crate::jobs::{CASE_BYTES, JOB_BYTES};
use crate::runner::harness::{Case, Completed};
use crate::runner::{clock, incomplete};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::owned;
use fastgate_run::database::TargetDatabase;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::Scope;

/// What a worker runs on the slot it got.
enum Work<'e> {
    /// The case whose turn won the slot, behind the open gate.
    Case(Launch, Arc<Case>, Active<'e>),
    /// The target's doctest call, which runs once.
    Doctests(Launch),
}

impl Work<'_> {
    fn launch(&mut self) -> &mut Launch {
        let (Self::Case(launch, ..) | Self::Doctests(launch)) = self;
        launch
    }
}

/// The turn of a doctest call that has no case beside it to start.
const UNTIMED: Next = Next::Case {
    failed: false,
    takes: Takes::Unknown,
};

/// The parts of one target's pool that its workers share.
#[derive(Clone, Copy)]
pub(super) struct Desk<'e> {
    pub pool: &'e Pool<'e, 'e>,
    pub queue: &'e Queue<'e, Arc<Case>>,
    pub counts: &'e Counts,
    pub asker: &'e Asker<'e>,
}

/// Asks for slots while the target has work waiting, until none can come or the target's time is
/// up. A target that could not use a slot, at its cap or behind its closed gate, stands in no line, so
/// it holds back no other.
pub(super) fn dispatch<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    desk: Desk<'e>,
    send: mpsc::SyncSender<Msg>,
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
        (self.queue.has_waiting() || self.doctests_wait()) && !self.pool.quiet.paused()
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
    fn next(&self) -> Option<Work<'e>> {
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
    /// case, so a case still starts where the call does not fit. The slot, the gate and the case are
    /// one choice, and the slot comes first, so whoever waits behind the gate waits only for cases
    /// that run.
    fn ask(&self) -> Result<Option<Work<'e>>, String> {
        let choice = self.queue.choose();
        let job = self.doctests_wait().then_some(JOB_BYTES);
        let (next, each) = match (choice.next(), job) {
            (Some(next), _) => (next, CASE_BYTES),
            // No run times the call, so it counts as long.
            (None, Some(job)) => (UNTIMED, job),
            (None, None) => return Ok(None),
        };
        let Some(launch) = self.asker.launch(next, each, job)? else {
            return Ok(None);
        };
        if launch.is_job() && self.counts.doctests.swap(false, Ordering::AcqRel) {
            return Ok(Some(Work::Doctests(launch)));
        }
        if let Some(active) = self.pool.quiet.enter()
            && let Some(case) = choice.claim()
        {
            return Ok(Some(Work::Case(launch, case, active)));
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
    fn start<'s>(self, scope: &'s Scope<'s, 'e>, mut work: Work<'e>, send: mpsc::SyncSender<Msg>)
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
                Some(Work::Case(launch, case, _active)) => {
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
    fn work(&self, mut next: Option<Work<'e>>, send: &mpsc::SyncSender<Msg>) {
        let _working = self.counts.enter();
        while let Some(work) = next {
            let goes_on = match work {
                Work::Doctests(launch) => self.doctests(launch),
                Work::Case(launch, case, _active) => self.case(&case, launch, send),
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
        let fault = doctests.run(launch, &|| self.queue.stopped());
        let whole = fault.is_none();
        if let Some(why) = fault {
            lock(&self.counts.faults).push(why);
            self.queue.stop();
        }
        whole
    }

    /// Runs a claimed case. `false` when the worker must stop.
    fn case(&self, case: &Case, launch: Launch, send: &mpsc::SyncSender<Msg>) -> bool {
        if lock(&self.counts.started).is_none() {
            self.counts.early.fetch_add(1, Ordering::Relaxed);
        }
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

    /// Runs one claimed case, which holds `launch` until its process is shown gone, and sends its
    /// result. `false` when the worker must stop.
    fn one(&self, case: &Case, launch: Launch, send: &mpsc::SyncSender<Msg>) -> bool {
        let (pool, queue) = (self.pool, self.queue);
        let (ctx, deadline, case_wrap) = (pool.ctx, pool.deadline, pool.case_wrap);
        self.counts.ran.fetch_add(1, Ordering::AcqRel);
        // A case stopped before its launch started nothing, so its slot goes back.
        let unstarted = |launch: Launch, why: Diagnostic| {
            let why = match launch.end(Ended::NotStarted) {
                Ok(()) => why,
                Err(kept) => *incomplete(ctx, kept),
            };
            stopped(queue, send, why, case);
            false
        };
        if clock::now() >= deadline {
            let why = crate::runner::remaining(ctx, deadline).expect_err("expired target deadline");
            return unstarted(launch, *why);
        }
        let session = match pool.database.map(TargetDatabase::session).transpose() {
            Ok(session) => session,
            Err(why) => return unstarted(launch, why.clone()),
        };
        let database = session.zip(pool.database);
        let run = || case.run(ctx, deadline, (case_wrap, database));
        let (done, ended) = catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| {
            owned::block_launches();
            let why = "a Rust case launcher stopped unexpectedly";
            let done = Completed::fault(Diagnostic::error(&code::INTERRUPTED, why));
            (done, Ended::Unknown(why.into()))
        });
        if let Err(kept) = launch.end(ended) {
            stopped(queue, send, *incomplete(ctx, kept), case);
            return false;
        }
        let first = pool.fail_fast && done.failed() && queue.stop();
        if owned::launches_blocked() {
            queue.stop();
        }
        let done = Msg::Done(Box::new(done), first, Arc::clone(&case.binary));
        if send.send(done).is_err() {
            queue.stop();
            return false;
        }
        true
    }
}

/// Stops the queue with `why` as its fault, sent once whichever worker stops it first.
fn stopped(
    queue: &Queue<'_, Arc<Case>>,
    send: &mpsc::SyncSender<Msg>,
    why: Diagnostic,
    case: &Case,
) {
    if queue.stop() {
        let _ = send.send(Msg::Done(
            Box::new(Completed::fault(why)),
            false,
            Arc::clone(&case.binary),
        ));
    }
}
