//! Time this process spent waiting for a shared resource another process held, counted where the
//! wait happens and read where a target's report is made, which may be crates apart.

use crate::sync::lock;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The time in which at least one thread waited, over the process's life. Threads that wait at the
/// same time count once, so a span's wait is never longer than the span.
pub struct Waited(Mutex<Waits>);

struct Waits {
    waiting: usize,
    /// When the first of those that wait now began.
    since: Option<Instant>,
    /// The time before that.
    over: Duration,
}

/// This thread waits until this is dropped.
pub struct Waiting<'a>(&'a Waited);

impl Waited {
    const fn new() -> Self {
        Self(Mutex::new(Waits {
            waiting: 0,
            since: None,
            over: Duration::ZERO,
        }))
    }

    pub fn waiting(&self) -> Waiting<'_> {
        let mut waits = lock(&self.0);
        waits.waiting += 1;
        waits.since.get_or_insert_with(Instant::now);
        Waiting(self)
    }

    /// The time waited so far. The wait of one span is the difference of two readings.
    pub fn so_far(&self) -> Duration {
        let waits = lock(&self.0);
        waits.over + waits.since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut waits = lock(&self.0.0);
        waits.waiting -= 1;
        if waits.waiting == 0
            && let Some(since) = waits.since.take()
        {
            waits.over += since.elapsed();
        }
    }
}

/// Waits for a place among the test database broker's own connections to a server, which every
/// fastgate process on the machine shares.
pub static DATABASE_BROKER: Waited = Waited::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_add_up_and_those_at_the_same_time_count_once() {
        let waited = Waited::new();
        assert_eq!(waited.so_far(), Duration::ZERO);
        let began = Instant::now();
        let both = [waited.waiting(), waited.waiting()];
        std::thread::sleep(Duration::from_millis(20));
        drop(both);
        let once = waited.so_far();
        assert!(once >= Duration::from_millis(20) && once <= began.elapsed());
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(waited.so_far(), once, "nobody waits");
        let again = waited.waiting();
        std::thread::sleep(Duration::from_millis(5));
        assert!(waited.so_far() >= once + Duration::from_millis(5), "still");
        drop(again);
    }
}
