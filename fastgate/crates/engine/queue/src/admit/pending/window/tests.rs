//! A machine of 32 threads with a budget of 24. Each test sets its counters, the run beside the new
//! one and the reading kept, so the load of the real machine decides nothing.

use crate::store::LeaseFile;
use crate::store::fake_cpu::{Counters, reads_and_waits, while_waiting};
use crate::{Lease, Probe, Queue, Store};
use fastgate_base::amount::Amount;
use fastgate_base::time::now_ms;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::queue as code;
use fastgate_schedule::model::{self, Limits, Machine, Pace, Ticket};
use fastgate_schedule::{Request, Wait};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;
/// What one admission costs with no wait: one reading and no window.
const AT_ONCE: (usize, usize) = (1, 0);
/// One window more: its first reading, and the one that ends it.
const ONE_WINDOW: (usize, usize) = (2, 1);
/// The clock of Windows moves in steps of up to 16 ms, so a wait can end that much early.
const CLOCK_STEP: Duration = Duration::from_millis(16);

struct Desk {
    _dir: tempfile::TempDir,
    queue: Queue,
    held: Vec<LeaseFile>,
}

/// The counters while the run `peer` keeps `threads` busy and nothing else works.
fn peer_uses(threads: u32) -> Counters {
    Counters {
        cpus: 32,
        busy: threads,
        runs: [("peer", threads)].into(),
    }
}

impl Desk {
    fn new(counters: &Counters) -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let limits = Limits {
            reserve_cpu: Amount::Count(8),
            ..Limits::fixture(GIB)
        };
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let mut queue = Queue::of_a_run(store, limits);
        let mut machine = Machine::fixed(32, 128 * GIB, 128 * GIB);
        machine.load1 = f64::from(counters.busy);
        queue.probe = Probe::Fixed(machine);
        counters.clone().set();
        Self {
            _dir: dir,
            queue,
            held: Vec::new(),
        }
    }

    /// The run `peer` has held `threads` threads for `age_ms`.
    fn beside(mut self, threads: u32, age_ms: u64) -> Self {
        let held = self.holds("peer", threads, age_ms);
        self.held.push(held);
        self
    }

    /// The lease of a run that has held `threads` threads for `age_ms`. At 0 it has just started,
    /// however long the test takes.
    fn holds(&self, run: &str, threads: u32, age_ms: u64) -> LeaseFile {
        let mut lease = model::Lease::fixture(Ticket::fixture(run, threads, GIB), threads);
        lease.grant.at_ms = match age_ms {
            0 => u64::MAX,
            age_ms => now_ms() - age_ms,
        };
        let admission = self.queue.store.admission().expect("admission");
        let held = self.queue.store.write_lease(&admission, &lease);
        held.expect("the lease")
    }

    /// Ends one of `ending` in each window that this thread waits for.
    fn end_in_each_window(&self, ending: &[&str]) {
        let leases = ending.iter().map(|run| self.holds(run, 1, 60_000));
        let leases = RefCell::new(leases.collect::<Vec<_>>());
        while_waiting(move || drop(leases.borrow_mut().pop()));
    }

    /// Keeps one reading, taken `age_ms` ago.
    fn read(self, counters: &Counters, age_ms: u64) -> Self {
        let leases = self.queue.store.scan().expect("scan").leases;
        self.queue.store.seed_cpu(counters, age_ms, &leases);
        self
    }

    fn admit(&self, request: Request, wait: Wait) -> Result<Lease, Box<Diagnostic>> {
        self.queue.admit(request, wait, &mut |_| {})
    }

    /// The threads a new run gets that takes `most` and starts on one.
    fn width(&self, most: u32) -> u32 {
        let lease = self.admit(run("new", most), hour()).expect("a lease");
        lease.threads()
    }
}

fn run(name: &str, most: u32) -> Request {
    let mut request = Request::fixture(name, most, GIB);
    request.ask.threads_min = 1;
    request.class = model::Class::Edit;
    request
}

fn hour() -> Wait {
    Wait::Until(Instant::now() + Duration::from_secs(3_600))
}

/// The run beside it holds 23 of the 24 threads and uses two of them.
#[test]
fn a_run_beside_an_idle_one_starts_wide_without_a_recent_reading() {
    let idle = peer_uses(2);
    let desk = Desk::new(&idle).beside(23, 60_000).read(&idle, 11_000);
    assert_eq!((desk.width(24), reads_and_waits()), (22, ONE_WINDOW));
}

/// A suite that could start on one thread waits for its floor. It was offered a thread, so it measures
/// as well, and does not wait until a whole window has passed.
#[test]
fn a_suite_that_waits_for_its_floor_beside_an_idle_run_measures_too() {
    let desk = Desk::new(&peer_uses(2)).beside(23, 60_000);
    let mut suite = run("new", 24);
    suite.class = model::Class::Suite;
    let lease = desk.admit(suite, hour()).expect("a lease");
    assert_eq!((lease.threads(), reads_and_waits()), (22, ONE_WINDOW));
}

/// The only reading is the one that admitted the run beside it. A window from there on begins
/// before that run, so it says too little about it.
#[test]
fn a_reading_from_before_the_other_run_is_no_recent_one() {
    let idle = peer_uses(2);
    let desk = Desk::new(&idle).beside(23, 5_000).read(&idle, 5_500);
    assert_eq!((desk.width(24), reads_and_waits()), (22, ONE_WINDOW));
}

/// A run that will not wait for its turn measures before it leaves. One that is offered a thread
/// takes it, because another run could have it after the window.
#[test]
fn a_run_that_will_not_wait_for_its_turn_measures_only_before_it_leaves() {
    let refused = Desk::new(&peer_uses(2)).beside(24, 60_000);
    let lease = refused.admit(run("new", 24), Wait::No).expect("a lease");
    assert_eq!((lease.threads(), reads_and_waits()), (22, ONE_WINDOW));
    let offered = Desk::new(&peer_uses(2)).beside(23, 60_000);
    let lease = offered.admit(run("new", 24), Wait::No).expect("a lease");
    assert_eq!((lease.threads(), reads_and_waits()), (1, AT_ONCE));
}

/// A run that waits for its turn has a window of a second soon, so it needs no short one. The run
/// beside it may only pause for a moment.
#[test]
fn a_run_that_waits_for_its_turn_borrows_on_a_whole_window_only() {
    let idle = peer_uses(2);
    let desk = Desk::new(&idle).beside(24, 5_000).read(&idle, 5_500);
    let started = Instant::now();
    assert_eq!(desk.width(24), 22);
    let waited = started.elapsed();
    let whole = Duration::from_secs(1);
    assert!(waited + CLOCK_STEP >= whole, "{waited:?}");
    assert_eq!(reads_and_waits().1, 0);
}

/// The end of another run takes the reading that the window began with, so the run waits for one
/// more window. It never waits for a third.
#[test]
fn a_run_that_ends_in_the_window_costs_one_window_more() {
    let desk = Desk::new(&peer_uses(2)).beside(22, 60_000);
    desk.end_in_each_window(&["one"]);
    assert_eq!((desk.width(24), reads_and_waits()), (22, (3, 2)));
    let desk = Desk::new(&peer_uses(2)).beside(20, 60_000);
    desk.end_in_each_window(&["one", "two", "three"]);
    assert_eq!((desk.width(24), reads_and_waits()), (3, (3, 2)));
}

#[test]
fn a_busy_machine_still_gives_a_narrow_start() {
    let desk = Desk::new(&peer_uses(23)).beside(23, 60_000);
    assert_eq!((desk.width(24), reads_and_waits()), (1, ONE_WINDOW));
}

#[test]
fn a_run_that_needs_no_reading_waits_for_none() {
    let idle = peer_uses(2);
    let alone = Desk::new(&Counters {
        cpus: 32,
        ..Counters::default()
    });
    assert_eq!((alone.width(24), reads_and_waits()), (24, AT_ONCE));
    let fits = Desk::new(&idle).beside(16, 60_000);
    assert_eq!((fits.width(8), reads_and_waits()), (8, AT_ONCE));
    let read = Desk::new(&idle).beside(23, 60_000).read(&idle, 500);
    assert_eq!((read.width(24), reads_and_waits()), (22, AT_ONCE));
}

/// A run in its first second keeps its whole grant, whatever a window shows, because it has not
/// started its work yet.
#[test]
fn no_window_is_taken_when_it_could_not_widen_the_run() {
    let idle = peer_uses(2);
    let young = Desk::new(&idle).beside(23, 0);
    assert_eq!((young.width(24), reads_and_waits()), (1, AT_ONCE));

    let capped = Desk::new(&idle).beside(8, 60_000);
    let mut request = run("new", 24);
    request.checkout_cap.threads = Some(12);
    let lease = capped.admit(request, hour()).expect("a lease");
    assert_eq!((lease.threads(), reads_and_waits()), (4, AT_ONCE));

    // On one thread it takes a tenth of a second longer, however long it could wait for its turn.
    for patience in [300, 3_600] {
        let short = Desk::new(&idle).beside(23, 60_000);
        let mut request = run("new", 24);
        request.pace = Pace::new(100, 200_000);
        let wait = Wait::Until(Instant::now() + Duration::from_secs(patience));
        let lease = short.admit(request, wait).expect("a lease");
        assert_eq!((lease.threads(), reads_and_waits()), (1, AT_ONCE));
    }
}

#[test]
fn no_other_run_waits_for_the_window() {
    let desk = Desk::new(&peer_uses(2)).beside(23, 60_000);
    let free = Rc::new(Cell::new(false));
    let (store, seen) = (desk.queue.store.clone(), free.clone());
    while_waiting(move || {
        let soon = Instant::now() + Duration::from_secs(5);
        seen.set(store.admission_until_checked(soon, &|| Ok(())).is_ok());
    });
    assert_eq!((desk.width(24), free.get()), (22, true));
}

/// Three runs that each take and use eight threads start together, with 22 threads idle.
#[test]
fn runs_that_start_together_share_the_idle_threads() {
    let mut idle = peer_uses(2);
    (idle.runs).extend(["a", "b", "c"].map(|run| (run, 8)));
    let desk = Desk::new(&idle).beside(23, 60_000);
    let ready = std::sync::Barrier::new(3);
    let leases = std::thread::scope(|scope| {
        let runs = ["a", "b", "c"].map(|name| {
            let (queue, idle, ready) = (&desk.queue, idle.clone(), &ready);
            scope.spawn(move || {
                idle.set();
                ready.wait();
                queue.admit(run(name, 8), hour(), &mut |_| {})
            })
        });
        runs.map(|run| run.join().expect("no panic").expect("a lease"))
    });
    let mut widths = leases.each_ref().map(Lease::threads);
    widths.sort_unstable();
    assert_eq!(widths, [6, 8, 8]);
    let refused = desk.admit(run("late", 8), Wait::No).expect_err("no room");
    assert_eq!(refused.code.id, code::WOULD_WAIT.id);
}

/// A run that must have started by a deadline does not spend the time it has left on a window.
#[test]
fn a_run_close_to_its_deadline_has_no_time_for_a_window() {
    let within = |ms| Wait::Until(Instant::now() + Duration::from_millis(ms));
    assert!(!super::has_time(within(400)));
    assert!(super::has_time(hour()));
    assert!(super::has_time(Wait::No));
}

#[test]
fn retaining_outputs_never_samples_cpu_again() {
    let desk = Desk::new(&peer_uses(0));
    let lease = desk.admit(run("parent", 16), hour()).unwrap();
    let before = reads_and_waits();
    let _claim = desk
        .queue
        .grant_supplemental_claim(&lease, model::Ask::none())
        .unwrap();
    assert_eq!(reads_and_waits(), before);
}
