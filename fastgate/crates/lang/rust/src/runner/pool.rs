//! Run one case per child. A target retries failures first, then the other cases.
//! Longer times come first in each group. Edits break ties. Each case takes a
//! test slot of the run, and runs in its own target's home, under its own
//! target's deadline, fail-fast and report. The target's doctest call can take a slot too, while
//! the cases run.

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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

/// Runs `jobs` as the run has slots for them.
pub(super) fn execute(pool: &Pool<'_, '_>, jobs: Vec<Arc<Case>>, sink: &mut dyn ResultSink) -> Run {
    if jobs.is_empty() {
        return Run::default();
    }
    let fed = execute_fed(pool, sink, |feed| {
        feed.rest(jobs);
        feed.release(Vec::new());
    });
    fed.run
}

/// The feeder's handle on a pool it fills while the pool runs.
pub(super) struct Feed<'e> {
    pool: &'e Pool<'e, 'e>,
    queue: &'e Queue<'e, Arc<Case>>,
    counts: &'e Counts,
    send: mpsc::Sender<Msg>,
}

/// What the pool's workers count while they run.
#[derive(Default)]
struct Counts {
    /// Workers now, and the most there were at once, for the target's note.
    working: AtomicUsize,
    most: AtomicUsize,
    /// The doctest call may start now and has not yet.
    doctests: AtomicBool,
    /// Cases claimed before the build was judged.
    early: AtomicUsize,
    /// Cases claimed at all.
    ran: AtomicUsize,
    /// When the build was judged and the last case joined the queue.
    started: Mutex<Option<Instant>>,
    faults: Mutex<Vec<Diagnostic>>,
}

/// One worker, counted until this is dropped.
struct Working<'c>(&'c AtomicUsize);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Counts {
    fn enter(&self) -> Working<'_> {
        let now = self.working.fetch_add(1, Ordering::AcqRel) + 1;
        self.most.fetch_max(now, Ordering::AcqRel);
        Working(&self.working)
    }
}

impl Feed<'_> {
    /// Adds cases to the target's queue, in inventory order.
    pub(super) fn add(&self, cases: impl IntoIterator<Item = Arc<Case>>) {
        self.queue.add(cases);
    }

    /// Adds the last cases, once the target's build and listing are done, and lets the doctest call
    /// start beside them when they outlast it.
    pub(super) fn rest(&self, cases: Vec<Arc<Case>>) {
        *lock(&self.counts.started) = Some(Instant::now());
        // Said before the cases join, so the call gets the first slot.
        let doctests = self.outlast_doctests(&cases);
        self.counts.doctests.store(doctests, Ordering::Release);
        self.queue.add(cases);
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

    /// Whether the doctest call runs on one slot beside `cases` and those that already wait or run:
    /// when the target may have another slot, and these cases alone, by the times their history
    /// records, last at least as long as the call does on one thread. A target whose times are
    /// unknown runs its doctests after its cases.
    fn outlast_doctests(&self, cases: &[Arc<Case>]) -> bool {
        let width = self.pool.member.cap();
        let new = cases.iter().map(|case| self.queue.recorded(&case.id));
        let times = self.queue.times_left().into_iter().chain(new).flatten();
        let (sum, longest) = times.fold((Duration::ZERO, Duration::ZERO), |(sum, longest), one| {
            (sum.saturating_add(one), longest.max(one))
        });
        width > 1
            && self
                .pool
                .doctests
                .is_some_and(|doctests| doctests.alone <= longest.max(sum / width))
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
    feed: impl FnOnce(&Feed<'_>) -> R + Send,
) -> Fed<R> {
    let mut run = Run::default();
    let queue = Queue::open(pool.ctx.case_order, pool.member.cap() as usize).edited(pool.edited);
    let counts = Counts::default();
    let asker = pool.member.asker();
    let mut reader = Reader::default();
    let mut result = None;
    let mut test_run = None;
    std::thread::scope(|scope| {
        // No worker waits here for the reader: it gave its slot back, so another would start.
        let (send, receive) = mpsc::channel::<Msg>();
        let desk = workers::Desk {
            pool,
            queue: &queue,
            counts: &counts,
            asker: &asker,
        };
        if let Err(error) = start_dispatcher(scope, desk, send.clone()) {
            run.faults.push(Diagnostic::error(
                &code::CANNOT_START,
                format!("could not start the Rust case dispatcher: {error}"),
            ));
            queue.stop();
        }
        let handle = Feed {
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

/// Starts the thread that asks the run for slots and starts the target's workers on them.
fn start_dispatcher<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    desk: workers::Desk<'e>,
    send: mpsc::Sender<Msg>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("rust-case-ask".into())
        .spawn_scoped(scope, move || workers::dispatch(scope, desk, send))
        .map(drop)
}

/// Starts the feeder's thread. Once it ends the queue takes no more cases. A feeder that panicked
/// leaves nothing it could vouch for, and one whose build was never judged leaves cases that must
/// not go on, so the queue is stopped.
fn start_feeder<'s, 'e: 's, R: Send + 's>(
    scope: &'s Scope<'s, 'e>,
    handle: Feed<'e>,
    feed: impl FnOnce(&Feed<'_>) -> R + Send + 's,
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
        counts.most.load(Ordering::Acquire),
        started.elapsed().as_secs_f64(),
    ));
    let early = counts.early.load(Ordering::Acquire);
    if early > 0 {
        ctx.launcher.note(&format!(
            "native pool: {early} of the cases started before the target's build ended"
        ));
    }
}

#[cfg(test)]
mod tests;
