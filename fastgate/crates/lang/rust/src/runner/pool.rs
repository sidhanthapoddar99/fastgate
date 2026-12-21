//! Run one case per child. A target retries failures first, then the other cases.
//! Longer times come first in each group. Edits break ties. They run on the
//! target's own slots, and on the slots other Rust targets of the run lend while
//! they have no case waiting. Each case still runs in its own target's home, under its own
//! target's deadline, fail-fast and report. The target's doctest call can take one of its own slots
//! while the cases run.

pub(super) mod edited;
mod queue;
pub(super) mod quiet;
pub(super) mod slots;
mod workers;

use super::cargo::Binary;
use super::docs::beside::Doctests;
use super::harness::{Case, Completed};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::Retire;
use fastgate_run::case::{CaseId, CaseResult};
use fastgate_run::contract::{ResultSink, RunCtx};
use fastgate_run::process::finish_case_group;
use queue::Queue;
use slots::Member;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::Scope;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Run {
    pub rows: Vec<CaseResult>,
    pub faults: Vec<Diagnostic>,
    pub first_failure: Option<CaseId>,
}

/// What every worker of one target's pool shares.
pub(super) struct Pool<'p, 'c> {
    pub ctx: &'p RunCtx<'c>,
    pub deadline: Instant,
    pub fail_fast: bool,
    pub case_wrap: &'p [String],
    /// What gives each case a copy of the target's test database.
    pub database: Option<&'p fastgate_run::database::TargetDatabase<'p>>,
    pub member: &'p Member,
    /// The gate early cases pass, so none starts while the target's Cargo processes are proved
    /// retired.
    pub quiet: &'p quiet::Quiet,
    /// The most cases of this target that run at once, its own slots and lent ones together:
    /// its declared thread cap, or no cap.
    pub cap: usize,
    /// The target's doctest call, when it may run beside the cases.
    pub doctests: Option<&'p Doctests<'p, 'c>>,
    /// The folders of the packages the run's change edits, whose cases start first.
    pub edited: &'p std::collections::BTreeSet<std::path::PathBuf>,
}

/// What reaches the pool's reader: a case's end, or the feeder's word on the cases held so far.
enum Msg {
    /// A case's end, whether it was the target's first failure, and the binary it ran.
    Done(Box<Completed>, bool, Arc<Binary>),
    /// The build is judged: report every held case and each later one as it ends, except those of
    /// these stale binaries.
    Release(Vec<Arc<Binary>>),
    /// The build is not sound for what ran early: drop every held case and each later one.
    Discard,
}

/// How a fed pool ended.
pub(super) struct Fed<R> {
    pub run: Run,
    /// The feeder's own result, or `None` when its thread could not start or panicked.
    pub feed: Option<R>,
    /// Whether the feeder discarded what ran early, so nothing of this pool counts.
    pub discarded: bool,
}

/// Runs `jobs` on the target's own slots and the slots other targets lend.
pub(super) fn execute(
    pool: &Pool<'_, '_>,
    jobs: Vec<Arc<Case>>,
    requested_width: u32,
    sink: &mut dyn ResultSink,
) -> Run {
    if jobs.is_empty() {
        return Run::default();
    }
    let fed = execute_fed(pool, sink, |feed| {
        let doctests = feed.outlast_doctests(requested_width, &jobs);
        // The home workers are counted before any case waits, so no lent slot is taken past the
        // target's cap while they start.
        feed.start_home(requested_width, jobs.len(), doctests);
        feed.add(jobs);
        feed.close();
        feed.release(Vec::new());
    });
    fed.run
}

/// The feeder's handle on a pool it fills while the pool runs.
pub(super) struct Feed<'s, 'e> {
    scope: &'s Scope<'s, 'e>,
    pool: &'e Pool<'e, 'e>,
    queue: &'e Queue<'e, Arc<Case>>,
    counts: &'e Counts,
    send: mpsc::SyncSender<Msg>,
}

/// What the pool's workers count while they run.
#[derive(Default)]
struct Counts {
    /// Own slots with a worker, set once the feeder starts them.
    home: AtomicUsize,
    /// Own slots whose worker may run a case now: the doctest call's joins once that ended.
    working: AtomicUsize,
    /// Lent slots with a worker now.
    running: AtomicUsize,
    /// Cases run on lent slots.
    lent: AtomicUsize,
    /// Cases claimed before the own slots' workers started.
    early: AtomicUsize,
    /// Cases claimed at all.
    ran: AtomicUsize,
    started: Mutex<Option<Instant>>,
    faults: Mutex<Vec<Diagnostic>>,
}

impl Feed<'_, '_> {
    /// Adds cases to the target's queue, in inventory order.
    pub(super) fn add(&self, cases: impl IntoIterator<Item = Arc<Case>>) {
        self.queue.add(cases);
    }

    /// No case is added after this.
    pub(super) fn close(&self) {
        self.queue.close();
    }

    /// Drops the waiting cases of these binaries.
    pub(super) fn forget(&self, stale: &[Arc<Binary>]) {
        let names: Vec<&str> = stale.iter().map(|binary| binary.id.as_str()).collect();
        self.queue.retain(
            |case| !stale.iter().any(|binary| Arc::ptr_eq(binary, &case.binary)),
            &names,
        );
    }

    /// Whether the queue was stopped, by a failure under fail-fast, the deadline or a fault.
    pub(super) fn stopped(&self) -> bool {
        self.queue.stopped()
    }

    /// Whether the doctest call runs beside `cases` on one slot: when that slot is not the only one,
    /// and the cases alone, by the times their history records, last at least as long as the call
    /// does on one thread. A target whose times are unknown runs its doctests after its cases.
    pub(super) fn outlast_doctests(&self, requested: u32, cases: &[Arc<Case>]) -> bool {
        let width = requested.min(self.pool.member.width() as u32);
        let times = cases.iter().filter_map(|c| self.queue.recorded(&c.id));
        let (sum, longest) = times.fold((Duration::ZERO, Duration::ZERO), |(sum, longest), one| {
            (sum.saturating_add(one), longest.max(one))
        });
        width > 1
            && self
                .pool
                .doctests
                .is_some_and(|doctests| doctests.alone <= longest.max(sum / width))
    }

    /// Starts one worker per own slot, up to `requested` and `jobs`, and lends the rest. The slots
    /// that are back come first, and the worker of another waits for it. With `doctests` one more
    /// slot runs the target's doctest call before any case. The target's build and listing are done.
    pub(super) fn start_home(&self, requested: u32, jobs: usize, doctests: bool) {
        let member = self.pool.member;
        // The target now runs on its own slots, so it borrows none of them back.
        member.reclaim();
        let jobs = jobs + usize::from(doctests);
        let width = (requested as usize).min(jobs).min(member.width());
        *lock(&self.counts.started) = Some(Instant::now());
        self.counts.home.store(width, Ordering::Release);
        let back = member.held_slots().unwrap_or_default();
        let mut slots: Vec<usize> = (0..member.width()).collect();
        slots.sort_by_key(|slot| !back.contains(slot));
        for slot in slots.split_off(width) {
            member.give(slot);
        }
        for (nth, slot) in slots.into_iter().enumerate() {
            if let Err(error) = workers::home(
                self.scope,
                self.pool,
                (self.queue, self.counts),
                (slot, doctests && nth == 0),
                self.send.clone(),
            ) {
                lock(&self.counts.faults).push(Diagnostic::error(
                    &code::CANNOT_START,
                    format!("could not start a Rust case worker: {error}"),
                ));
                self.queue.stop();
                break;
            }
        }
    }

    /// Reports the cases held so far and every later one, except those of `stale` binaries.
    pub(super) fn release(&self, stale: Vec<Arc<Binary>>) {
        let _ = self.send.send(Msg::Release(stale));
    }

    pub(super) fn discard(&self) {
        self.queue.stop();
        let _ = self.send.send(Msg::Discard);
    }
}

/// Runs a pool that `feed` fills from its own thread while the pool runs, such as with cases of
/// binaries Cargo has linked while it still builds others. Cases that end before the feeder
/// releases or discards them are held, so nothing reaches `sink` until the feeder vouches for it.
pub(super) fn execute_fed<R: Send>(
    pool: &Pool<'_, '_>,
    sink: &mut dyn ResultSink,
    feed: impl for<'s, 'e> FnOnce(&Feed<'s, 'e>) -> R + Send,
) -> Fed<R> {
    let mut run = Run::default();
    let queue = Queue::open(pool.ctx.case_order, pool.cap).edited(pool.edited);
    let counts = Counts::default();
    let mut reader = Reader::default();
    let mut result = None;
    let mut test_run = None;
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::sync_channel::<Msg>(pool.member.width().max(1));
        start_dispatcher(scope, pool, (&queue, &counts), send.clone());
        let handle = Feed {
            scope,
            pool,
            queue: &queue,
            counts: &counts,
            send,
        };
        let feeder = start_feeder(scope, handle, feed);
        if let Err(error) = &feeder {
            run.faults.push(Diagnostic::error(
                &code::CANNOT_START,
                format!("could not start the Rust case feeder: {error}"),
            ));
            queue.stop();
        }
        for msg in receive {
            if matches!(msg, Msg::Release(_)) {
                test_run.get_or_insert_with(|| {
                    fastgate_base::trace::target_span("test_run", pool.ctx.target)
                });
            }
            reader.read(msg, &mut run, sink);
        }
        if let Ok(feeder) = feeder {
            result = feeder.join().ok().flatten();
        }
    });
    let discarded = reader.unvouched(result.is_some());
    run.faults
        .extend(std::mem::take(&mut *lock(&counts.faults)));
    // Before the group is proved retired, because the call's own child is reaped here.
    run.faults.extend(pool.doctests.and_then(Doctests::retire));
    if counts.ran.load(Ordering::Acquire) > 0 {
        retire(pool, &mut run, &counts);
    }
    drop(test_run);
    Fed {
        run,
        feed: result,
        discarded,
    }
}

/// Starts the dispatcher that runs the target's cases on slots the run lends, when the target
/// shares the run's slots. Without it the target runs on its own slots alone, as a target always
/// could.
fn start_dispatcher<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    pool: &'e Pool<'e, 'e>,
    (queue, counts): (&'e Queue<'e, Arc<Case>>, &'e Counts),
    send: mpsc::SyncSender<Msg>,
) {
    if pool.member.shares() && pool.cap > 0 {
        let started = std::thread::Builder::new()
            .name("rust-case-borrow".into())
            .spawn_scoped(scope, move || {
                workers::borrow(scope, pool, queue, counts, send);
            });
        drop(started);
    }
}

/// Starts the feeder's thread. Once it ends the queue takes no more cases. A feeder that panicked
/// leaves nothing it could vouch for, and one that never started the target's own workers leaves
/// a queue nothing serves, which is stopped so the pool ends.
fn start_feeder<'s, 'e: 's, R: Send + 's>(
    scope: &'s Scope<'s, 'e>,
    handle: Feed<'s, 'e>,
    feed: impl for<'a, 'b> FnOnce(&Feed<'a, 'b>) -> R + Send + 's,
) -> std::io::Result<std::thread::ScopedJoinHandle<'s, Option<R>>> {
    std::thread::Builder::new()
        .name("rust-case-feed".into())
        .spawn_scoped(scope, move || {
            let fed = catch_unwind(AssertUnwindSafe(|| feed(&handle)));
            handle.queue.close();
            if fed.is_err() {
                handle.discard();
            } else if lock(&handle.counts.started).is_none() {
                handle.queue.stop();
            }
            drop(handle);
            fed.ok()
        })
}

/// The pool's reader: keeps each ended case once the feeder vouches for it.
struct Reader {
    /// Cases that ended before the feeder's word, or `None` once it gave it.
    held: Option<Vec<(Completed, bool, Arc<Binary>)>>,
    /// Binaries whose cases never count.
    stale: Vec<Arc<Binary>>,
    discarded: bool,
    output_left: usize,
}

impl Default for Reader {
    fn default() -> Self {
        Self {
            held: Some(Vec::new()),
            stale: Vec::new(),
            discarded: false,
            output_left: 16 * 1024 * 1024,
        }
    }
}

impl Reader {
    fn read(&mut self, msg: Msg, run: &mut Run, sink: &mut dyn ResultSink) {
        match msg {
            Msg::Done(done, first, binary) => {
                if let Some(held) = &mut self.held {
                    held.push((*done, first, binary));
                } else if !self.discarded && !self.is_stale(&binary) {
                    take(run, &mut self.output_left, sink, *done, first);
                }
            }
            Msg::Release(stale) => {
                self.stale = stale;
                for (done, first, binary) in self.held.take().unwrap_or_default() {
                    if !self.is_stale(&binary) {
                        take(run, &mut self.output_left, sink, done, first);
                    }
                }
            }
            Msg::Discard => {
                self.discarded = true;
                self.held = None;
            }
        }
    }

    /// Whether anything of the pool ran without the feeder's word: it discarded, it never
    /// released cases that ended, or it gave no word at all.
    fn unvouched(self, fed: bool) -> bool {
        self.discarded || self.held.is_some_and(|held| !held.is_empty()) || !fed
    }

    fn is_stale(&self, binary: &Arc<Binary>) -> bool {
        self.stale.iter().any(|old| Arc::ptr_eq(old, binary))
    }
}

/// Notes the pool's run and retires every case tree the target started.
fn retire(pool: &Pool<'_, '_>, run: &mut Run, counts: &Counts) {
    note(pool, run, counts);
    let (retired, why) = finish_case_group();
    if retired != Retire::Clean {
        run.faults.push(Diagnostic::error(
            &code::INTERRUPTED,
            format!("the Rust case group did not retire cleanly ({retired:?})"),
        ));
    }
    if let Some(why) = why {
        run.faults.push(Diagnostic::error(&code::INTERRUPTED, why));
    }
}

/// Keeps one ended case: its faults, and its row within the target's output allowance.
fn take(
    run: &mut Run,
    output_left: &mut usize,
    sink: &mut dyn ResultSink,
    done: Completed,
    first: bool,
) {
    run.faults.extend(done.faults);
    if let Some(mut row) = done.row {
        let keep = row
            .output
            .floor_char_boundary(row.output.len().min(*output_left));
        row.output_bytes_dropped += row.output.len() - keep;
        row.output.truncate(keep);
        *output_left -= keep;
        if first {
            run.first_failure = Some(row.id.clone());
        }
        sink.case(row.clone());
        run.rows.push(row);
    }
}

fn note(pool: &Pool<'_, '_>, run: &Run, counts: &Counts) {
    let ctx = pool.ctx;
    let started = lock(&counts.started).unwrap_or_else(Instant::now);
    ctx.launcher.note(&format!(
        "native pool: {} cases with {} workers in {:.6}s",
        run.rows.len(),
        counts.home.load(Ordering::Acquire),
        started.elapsed().as_secs_f64(),
    ));
    let early = counts.early.load(Ordering::Acquire);
    if early > 0 {
        ctx.launcher.note(&format!(
            "native pool: {early} of the cases started before the target's build ended"
        ));
    }
    let lent = counts.lent.load(Ordering::Acquire);
    if lent > 0 {
        ctx.launcher.note(&format!(
            "native pool: {lent} of the cases ran on slots the run lent"
        ));
    }
}

#[cfg(test)]
mod tests;
