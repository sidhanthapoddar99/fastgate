//! A target's own clock, which its deadline is read against. It stands still while the target waits
//! for the builds of others, or for the memory they hold, and runs nothing itself: that time
//! belongs to the others, which have limits of their own. While anything of the target runs, the
//! clock goes on, so a build or a case that hangs still meets the deadline. So does whatever
//! fastgate itself does for the target, such as a copy of its database with the project's hooks,
//! or the proof that a command's processes are gone. A command that waits until the machine has
//! room to start it waits for others too.
//!
//! Each thread that works for a target beside its other threads says so with [`running`]. A thread
//! that waits does not run meanwhile, whatever it said before.

use fastgate_base::sync::lock;
use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What this worker's target does now. A worker runs one target at a time.
static TARGET: Mutex<Work> = Mutex::new(Work {
    running: 0,
    waiting: 0,
    since: None,
    stood: Duration::ZERO,
});

thread_local! {
    /// How many [`Running`] this thread holds, those a wait of it set aside left out.
    static MINE: Cell<usize> = const { Cell::new(0) };
}

struct Work {
    running: usize,
    waiting: usize,
    /// When the clock stopped, while it stands still.
    since: Option<Instant>,
    /// How long it stood still before.
    stood: Duration,
}

impl Work {
    fn change(&mut self, change: impl FnOnce(&mut Self)) {
        let now = Instant::now();
        if let Some(since) = self.since.take() {
            self.stood += now.duration_since(since);
        }
        change(self);
        let stands = self.waiting > 0 && self.running == 0;
        self.since = stands.then_some(now);
    }
}

/// How long the clock of this worker's targets stood still so far. What one target waited for others
/// is the difference of two readings.
pub fn stood() -> Duration {
    let work = lock(&TARGET);
    work.stood + work.since.map_or(Duration::ZERO, |since| since.elapsed())
}

/// Now, on the target's clock.
pub fn now() -> Instant {
    let work = lock(&TARGET);
    let now = work.since.unwrap_or_else(Instant::now);
    now.checked_sub(work.stood).unwrap_or(now)
}

/// The moment `deadline`, which is on the target's clock, comes if the clock goes on from here. A
/// check outside the target reads the machine's clock, so it takes this one.
pub fn real(deadline: Instant) -> Instant {
    let left = deadline.saturating_duration_since(now());
    Instant::now() + left
}

/// Something of the target runs on this thread until this is dropped.
#[derive(Debug)]
pub struct Running(PhantomData<*const ()>);

pub fn running() -> Running {
    MINE.set(MINE.get() + 1);
    lock(&TARGET).change(|work| work.running += 1);
    Running(PhantomData)
}

impl Drop for Running {
    fn drop(&mut self) {
        MINE.set(MINE.get() - 1);
        lock(&TARGET).change(|work| work.running -= 1);
    }
}

/// This thread waits for others until this is dropped, and runs nothing of the target meanwhile.
pub struct Waiting {
    /// What the thread ran when it began to wait.
    aside: usize,
    _thread: PhantomData<*const ()>,
}

pub fn waiting() -> Waiting {
    let aside = MINE.take();
    lock(&TARGET).change(|work| {
        work.running -= aside;
        work.waiting += 1;
    });
    Waiting {
        aside,
        _thread: PhantomData,
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        MINE.set(MINE.get() + self.aside);
        lock(&TARGET).change(|work| {
            work.waiting -= 1;
            work.running += self.aside;
        });
    }
}

/// Sleeps for `time` as a target that waits for others.
pub fn wait(time: Duration) {
    let _waiting = waiting();
    std::thread::sleep(time);
}

#[test]
fn the_clock_stands_still_while_the_target_waits_and_runs_nothing() {
    let mut work = Work {
        running: 0,
        waiting: 0,
        since: None,
        stood: Duration::ZERO,
    };
    let stands = |work: &Work| work.since.is_some();
    work.change(|work| work.waiting += 2);
    assert!(stands(&work));
    std::thread::sleep(Duration::from_millis(20));
    work.change(|work| work.running += 1);
    assert!(!stands(&work), "its own build or case runs");
    assert!(work.stood >= Duration::from_millis(20));
    work.change(|work| work.running -= 1);
    work.change(|work| work.waiting -= 1);
    assert!(stands(&work), "one still waits");
    work.change(|work| work.waiting -= 1);
    assert!(!stands(&work));
}
