//! Run one case per child. A target retries failures first, then the other cases.
//! Longer times come first in each group. Edits break ties. Each case takes a
//! test slot of the run, and runs in its own target's home, under its own
//! target's deadline, fail-fast and report. The target's doctest call can take a slot too, while
//! the cases run.

pub(super) mod edited;
mod queue;
pub(super) mod slots;
mod workers;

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
    /// The threads the target can count on. More of its cases can run while the run's cores are idle.
    pub width: u32,
    /// The target's doctest call, when it may run beside the cases.
    pub doctests: Option<&'p Doctests<'p, 'c>>,
    /// The folders of the packages the run's change edits, whose cases start first.
    pub edited: &'p std::collections::BTreeSet<std::path::PathBuf>,
}

/// A case's end, and whether it was the target's first failure.
type Done = (Completed, bool);

/// Runs `jobs` as the run has slots for them.
pub(super) fn execute(pool: &Pool<'_, '_>, jobs: Vec<Arc<Case>>, sink: &mut dyn ResultSink) -> Run {
    let mut run = Run::default();
    if jobs.is_empty() {
        return run;
    }
    let _run = fastgate_base::trace::target_span("test_run", pool.ctx.target);
    let began = Instant::now();
    let order = Queue::open(pool.ctx.case_order, pool.width as usize);
    let queue = order.edited(pool.edited);
    let counts = Counts::default();
    let doctests = outlast_doctests(pool, &queue, &jobs);
    counts.doctests.store(doctests, Ordering::Release);
    queue.add(jobs);
    let asker = pool.member.asker();
    let mut output_left = 16 * 1024 * 1024;
    std::thread::scope(|scope| {
        // No worker waits here for the reader: it gave its slot back, so another would start.
        let (send, receive) = mpsc::channel::<Done>();
        let desk = workers::Desk {
            pool,
            queue: &queue,
            counts: &counts,
            asker: &asker,
        };
        if let Err(error) = start_dispatcher(scope, desk, send) {
            run.faults.push(Diagnostic::error(
                &code::CANNOT_START,
                format!("could not start the Rust case dispatcher: {error}"),
            ));
        }
        for (done, first) in receive {
            take(&mut run, &mut output_left, sink, done, first);
        }
    });
    run.faults
        .extend(std::mem::take(&mut *lock(&counts.faults)));
    if counts.ran.load(Ordering::Acquire) > 0 {
        retire(pool, &mut run, &counts, began);
    }
    run
}

/// Whether the doctest call runs on one slot beside `cases`: when the target may have another slot,
/// and these cases alone, by the times their history records, last at least as long as the call
/// does on one thread. A target whose times are unknown runs its doctests after its cases.
fn outlast_doctests(
    pool: &Pool<'_, '_>,
    queue: &Queue<'_, Arc<Case>>,
    cases: &[Arc<Case>],
) -> bool {
    let width = pool.width;
    let times = cases.iter().filter_map(|case| queue.recorded(&case.id));
    let (sum, longest) = times.fold((Duration::ZERO, Duration::ZERO), |(sum, longest), one| {
        (sum.saturating_add(one), longest.max(one))
    });
    let doctests = pool.doctests.filter(|_| width > 1);
    doctests.is_some_and(|doctests| doctests.alone <= longest.max(sum / width))
}

/// What the pool's workers count while they run.
#[derive(Default)]
struct Counts {
    /// Workers now, and the most there were at once, for the target's note.
    working: AtomicUsize,
    most: AtomicUsize,
    /// The doctest call may start now and has not yet.
    doctests: AtomicBool,
    /// Cases claimed at all.
    ran: AtomicUsize,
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

/// Starts the thread that asks the run for slots and starts the target's workers on them.
fn start_dispatcher<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    desk: workers::Desk<'e>,
    send: mpsc::Sender<Done>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("rust-case-ask".into())
        .spawn_scoped(scope, move || workers::dispatch(scope, desk, send))
        .map(drop)
}

/// Notes the pool's run and retires every case tree the target started.
fn retire(pool: &Pool<'_, '_>, run: &mut Run, counts: &Counts, began: Instant) {
    note(pool, run, counts, began);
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

fn note(pool: &Pool<'_, '_>, run: &Run, counts: &Counts, began: Instant) {
    pool.ctx.launcher.note(&format!(
        "native pool: {} cases with {} workers in {:.6}s",
        run.rows.len(),
        counts.most.load(Ordering::Acquire),
        began.elapsed().as_secs_f64(),
    ));
}
