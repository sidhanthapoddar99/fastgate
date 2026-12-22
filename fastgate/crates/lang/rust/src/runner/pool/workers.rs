//! The pool's workers: one per own slot the target runs on, and one per slot another target of
//! the run lends, started by the dispatcher while the target has a case waiting.

use super::queue::Queue;
use super::slots::{Borrowed, Ended, Memory};
use super::{Counts, Msg, Pool};
use crate::jobs::{CASE_BYTES, JOB_BYTES};
use crate::runner::harness::{Case, Completed};
use crate::runner::{clock, incomplete};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::owned;
use fastgate_run::database::TargetDatabase;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::Scope;
use std::time::Duration;

/// How often a target with a case waiting and no free slot looks for a lent one.
const BORROW_TICK: Duration = Duration::from_millis(10);

/// Starts the worker of own slot `slot`: once the slot is back, it runs the target's cases on it
/// until none is left, then lends the slot. With `doctests` it first runs the target's doctest call, which a
/// stop of the cases ends too.
pub(super) fn home<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    pool: &'e Pool<'e, 'e>,
    (queue, counts): (&'e Queue<'e, Arc<Case>>, &'e Counts),
    (slot, doctests): (usize, bool),
    send: mpsc::SyncSender<Msg>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(format!("rust-case-{slot}"))
        .spawn_scoped(scope, move || {
            // Taken before the first claim, so no case waits for this slot while another is free.
            if !pool.member.take_unless(slot, &|| queue.finished()) {
                if !queue.finished() {
                    lock(&counts.faults).push(not_back(pool));
                    queue.stop();
                }
                return;
            }
            if let Some(doctests) = pool.doctests.filter(|_| doctests) {
                // Without its memory the call does not run here, and runs after the cases.
                let stop = || queue.stopped();
                let fault = match pool.member.memory(JOB_BYTES, &stop) {
                    Ok(Some(memory)) => {
                        let _runs = clock::running();
                        doctests.run(memory, &stop)
                    }
                    Ok(None) => None,
                    Err(why) => Some(*incomplete(pool.ctx, why)),
                };
                if let Some(why) = fault {
                    lock(&counts.faults).push(why);
                    queue.stop();
                }
            }
            // Counted before the first claim, so a claimed case is never missed.
            counts.working.fetch_add(1, Ordering::AcqRel);
            let working = Working(Some(&counts.working));
            let mut held = true;
            while has_room(pool, queue, counts)
                && let Some(case) = queue.claim_wait(pool.deadline)
            {
                if !held && !pool.member.take(slot) {
                    stopped(queue, &send, not_back(pool), &case);
                    break;
                }
                held = true;
                let Some(memory) = room(pool, queue, &case, &send) else {
                    break;
                };
                if !one(pool, (queue, counts), &case, memory, &send) {
                    break;
                }
                if !queue.has_waiting() && !queue.finished() {
                    // No case for this slot now: lend it until one arrives.
                    pool.member.give(slot);
                    held = false;
                }
            }
            // No case is left to claim. While another case of the target still runs, the target
            // cannot leave, so its slot is lent. The last case's slot is lent only while no target
            // of the run waits for threads; else it stays, to go back to the run as the target
            // leaves, not to a borrower whose case it would then wait for. One count down decides
            // which worker is the last, so two that end at once never both lend.
            if working.leave() > 1 || !pool.member.run_waits() {
                pool.member.give(slot);
            }
        })
        .map(drop)
}

/// Why a worker's own slot did not come back: the target's time is up, or the slot's file failed.
fn not_back(pool: &Pool<'_, '_>) -> Diagnostic {
    crate::runner::remaining(pool.ctx, pool.deadline)
        .err()
        .map_or_else(
            || {
                Diagnostic::error(
                    &code::INTERRUPTED,
                    "a Rust case worker could not take back its own test slot",
                )
            },
            |why| *why,
        )
}

/// One own slot's worker that may run a case, counted until it leaves or this is dropped.
struct Working<'c>(Option<&'c AtomicUsize>);

impl Working<'_> {
    /// Stops counting this worker, and returns how many were counted just before, itself included.
    fn leave(mut self) -> usize {
        self.0
            .take()
            .map_or(0, |count| count.fetch_sub(1, Ordering::AcqRel))
    }
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        if let Some(count) = self.0.take() {
            count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// Waits while the target runs as many cases as its cap allows, as it may just after its own
/// workers start while cases it began on lent slots still run. `false` once the queue is done or
/// the target's deadline passed.
fn has_room(pool: &Pool<'_, '_>, queue: &Queue<'_, Arc<Case>>, counts: &Counts) -> bool {
    loop {
        let busy = counts.home.load(Ordering::Acquire) + counts.running.load(Ordering::Acquire);
        if busy <= pool.cap {
            return true;
        }
        if queue.finished() || clock::now() >= pool.deadline {
            return false;
        }
        fastgate_base::trace::record_poll_wakeup();
        std::thread::sleep(BORROW_TICK);
    }
}

/// While the target has a case waiting and room under its cap, takes a slot another target of
/// the run lends and runs the target's cases on it, until the queue is done. It tells the run's
/// other targets whether the target wants a slot each time it looks, so a target that could not
/// use one, at its cap or behind its closed gate, keeps nobody waiting to lend it one.
pub(super) fn borrow<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    pool: &'e Pool<'e, 'e>,
    queue: &'e Queue<'e, Arc<Case>>,
    counts: &'e Counts,
    send: mpsc::SyncSender<Msg>,
) {
    while !queue.finished() {
        let busy = counts.home.load(Ordering::Acquire) + counts.running.load(Ordering::Acquire);
        let wants = busy < pool.cap && queue.has_waiting() && !pool.quiet.paused();
        pool.member.wants(wants);
        let slot = wants.then(|| pool.member.borrow()).flatten();
        let Some(slot) = slot else {
            fastgate_base::trace::record_poll_wakeup();
            std::thread::sleep(BORROW_TICK);
            continue;
        };
        counts.running.fetch_add(1, Ordering::AcqRel);
        let send = send.clone();
        let started = std::thread::Builder::new()
            .name("rust-case-lent".into())
            .spawn_scoped(scope, move || {
                run_lent(pool, queue, &slot, counts, &send);
                drop(slot);
                counts.running.fetch_sub(1, Ordering::AcqRel);
            });
        if started.is_err() {
            counts.running.fetch_sub(1, Ordering::AcqRel);
            fastgate_base::trace::record_poll_wakeup();
            std::thread::sleep(BORROW_TICK);
        }
    }
    pool.member.wants(false);
}

/// Runs the target's cases on a lent slot while its owner still lends it.
fn run_lent(
    pool: &Pool<'_, '_>,
    queue: &Queue<'_, Arc<Case>>,
    slot: &Borrowed,
    counts: &Counts,
    send: &mpsc::SyncSender<Msg>,
) {
    while slot.usable() {
        // Home workers that started after this one leave room for fewer lent ones.
        let busy = counts.home.load(Ordering::Acquire) + counts.running.load(Ordering::Acquire);
        if busy > pool.cap {
            break;
        }
        // The memory comes before the gate and the case, so whoever waits behind the gate waits
        // only for cases that run, and no case waits here while another slot is free for it.
        let over = || !slot.usable() || !queue.has_waiting() || pool.quiet.paused();
        let memory = match pool.member.memory(CASE_BYTES, &over) {
            Ok(Some(memory)) => memory,
            Ok(None) => break,
            Err(why) => {
                if queue.stop() {
                    lock(&counts.faults).push(*incomplete(pool.ctx, why));
                }
                break;
            }
        };
        let Some(_active) = pool.quiet.enter() else {
            return unused(memory, pool, queue, counts);
        };
        let Some(case) = queue.claim() else {
            return unused(memory, pool, queue, counts);
        };
        counts.lent.fetch_add(1, Ordering::Relaxed);
        if lock(&counts.started).is_none() {
            counts.early.fetch_add(1, Ordering::Relaxed);
        }
        if !one(pool, (queue, counts), &case, memory, send) {
            break;
        }
    }
}

/// Gives back the memory of a case that never started. A return that fails stops the run.
fn unused(memory: Memory, pool: &Pool<'_, '_>, queue: &Queue<'_, Arc<Case>>, counts: &Counts) {
    if let Err(why) = memory.end(Ended::NotStarted)
        && queue.stop()
    {
        lock(&counts.faults).push(*incomplete(pool.ctx, why));
    }
}

/// The memory of the claimed `case`, or `None` when the worker must stop, with its reason sent.
fn room(
    pool: &Pool<'_, '_>,
    queue: &Queue<'_, Arc<Case>>,
    case: &Case,
    send: &mpsc::SyncSender<Msg>,
) -> Option<Memory> {
    let ctx = pool.ctx;
    let why = match pool.member.memory(CASE_BYTES, &|| queue.stopped()) {
        Ok(Some(memory)) => return Some(memory),
        Ok(None) if queue.stopped() => return None,
        Ok(None) => crate::runner::remaining(ctx, pool.deadline)
            .err()
            .unwrap_or_else(|| incomplete(ctx, "no memory came free for a case")),
        Err(why) => incomplete(ctx, why),
    };
    stopped(queue, send, *why, case);
    None
}

/// Runs one claimed case, which holds `memory` until its process is shown gone, and sends its
/// result. `false` when the worker must stop.
fn one(
    pool: &Pool<'_, '_>,
    (queue, counts): (&Queue<'_, Arc<Case>>, &Counts),
    case: &Case,
    memory: Memory,
    send: &mpsc::SyncSender<Msg>,
) -> bool {
    let (ctx, deadline, case_wrap) = (pool.ctx, pool.deadline, pool.case_wrap);
    let _runs = clock::running();
    counts.ran.fetch_add(1, Ordering::AcqRel);
    // A case stopped before its launch started nothing, so its memory goes back.
    let unstarted = |memory: Memory, why: Diagnostic| {
        let why = match memory.end(Ended::NotStarted) {
            Ok(()) => why,
            Err(kept) => *incomplete(ctx, kept),
        };
        stopped(queue, send, why, case);
        false
    };
    if clock::now() >= deadline {
        let why = crate::runner::remaining(ctx, deadline).expect_err("expired target deadline");
        return unstarted(memory, *why);
    }
    let session = match pool.database.map(TargetDatabase::session).transpose() {
        Ok(session) => session,
        Err(why) => return unstarted(memory, why.clone()),
    };
    let database = session.zip(pool.database);
    let run = || case.run(ctx, deadline, (case_wrap, database));
    let (done, ended) = catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| {
        owned::block_launches();
        let why = "a Rust case launcher stopped unexpectedly";
        let done = Completed::fault(Diagnostic::error(&code::INTERRUPTED, why));
        (done, Ended::Unknown(why.into()))
    });
    if let Err(kept) = memory.end(ended) {
        stopped(queue, send, *incomplete(ctx, kept), case);
        return false;
    }
    let first = pool.fail_fast && done.failed() && queue.stop();
    if owned::launches_blocked() {
        queue.stop();
    }
    if send
        .send(Msg::Done(Box::new(done), first, Arc::clone(&case.binary)))
        .is_err()
    {
        queue.stop();
        return false;
    }
    true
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

#[cfg(test)]
mod tests {
    use super::Working;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Of two workers that leave at once, exactly one is the last, every time.
    #[test]
    fn of_two_workers_that_leave_at_once_exactly_one_is_the_last() {
        for _ in 0..500 {
            let count = AtomicUsize::new(2);
            let at_once = Barrier::new(2);
            let last = std::thread::scope(|scope| {
                let leave = || {
                    let working = Working(Some(&count));
                    at_once.wait();
                    working.leave() == 1
                };
                let (a, b) = (scope.spawn(leave), scope.spawn(leave));
                [a, b]
                    .map(|t| t.join().expect("a worker"))
                    .iter()
                    .filter(|&&l| l)
                    .count()
            });
            assert_eq!(last, 1);
            assert_eq!(count.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn a_worker_that_unwinds_counts_down_once() {
        let count = AtomicUsize::new(1);
        drop(Working(Some(&count)));
        assert_eq!(count.load(Ordering::Acquire), 0);
    }
}
