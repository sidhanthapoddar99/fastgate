//! Time this process spent waiting for a shared resource another process held, counted where the
//! wait happens and read where a target's report is made, which may be crates apart.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Milliseconds waited, summed over the process's life.
pub struct Waited(AtomicU64);

impl Waited {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub fn add(&self, waited: Duration) {
        let ms = u64::try_from(waited.as_millis()).unwrap_or(u64::MAX);
        self.0.fetch_add(ms, Ordering::Relaxed);
    }

    /// The milliseconds waited so far. The wait of one span is the difference of two readings.
    pub fn ms(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Waits for a place among the test database broker's own connections to a server, which every
/// fastgate process on the machine shares.
pub static DATABASE_BROKER: Waited = Waited::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_add_up() {
        let waited = Waited::new();
        waited.add(Duration::from_millis(300));
        waited.add(Duration::from_micros(2_500));
        assert_eq!(waited.ms(), 302);
    }
}
