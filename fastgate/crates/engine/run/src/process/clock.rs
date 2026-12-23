//! A target's own clock, which its deadline is read against. It stands still while the target waits
//! for the builds of others, or for the memory they hold, and runs nothing itself: that time
//! belongs to the others, which have limits of their own. While anything of the target runs, the
//! clock goes on, so a build or a case that hangs still meets the deadline. A command that waits
//! until the machine has room to start it waits for others too.

use fastgate_base::sync::lock;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What this worker's target does now. A worker runs one target at a time.
static TARGET: Mutex<Work> = Mutex::new(Work {
    running: 0,
    waiting: 0,
    since: None,
    stood: Duration::ZERO,
});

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

/// Something of the target runs until this is dropped.
#[derive(Debug)]
pub struct Running(());

pub fn running() -> Running {
    lock(&TARGET).change(|work| work.running += 1);
    Running(())
}

impl Drop for Running {
    fn drop(&mut self) {
        lock(&TARGET).change(|work| work.running -= 1);
    }
}

/// The target waits for others until this is dropped.
pub struct Waiting(());

pub fn waiting() -> Waiting {
    lock(&TARGET).change(|work| work.waiting += 1);
    Waiting(())
}

impl Drop for Waiting {
    fn drop(&mut self) {
        lock(&TARGET).change(|work| work.waiting -= 1);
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
