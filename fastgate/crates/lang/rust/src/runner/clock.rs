//! A target's own clock, which its deadline is read against. It stands still while the target waits
//! for another target's build: that time belongs to the other build, which has a limit of its own.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The microseconds this worker's target has waited for the builds of others.
static WAITED: AtomicU64 = AtomicU64::new(0);

/// Now, on the target's clock.
pub(super) fn now() -> Instant {
    let now = Instant::now();
    let waited = Duration::from_micros(WAITED.load(Ordering::Acquire));
    now.checked_sub(waited).unwrap_or(now)
}

/// Sleeps for `time`, and leaves it out of the target's clock.
pub(super) fn wait(time: Duration) {
    let began = Instant::now();
    std::thread::sleep(time);
    let waited = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX);
    WAITED.fetch_add(waited, Ordering::AcqRel);
}

#[test]
fn time_spent_waiting_for_another_build_does_not_pass_on_the_targets_clock() {
    let (real, own) = (Instant::now(), now());
    wait(Duration::from_millis(60));
    let (real, own) = (real.elapsed(), now().duration_since(own));
    assert!(
        own + Duration::from_millis(50) < real,
        "{own:?} of {real:?}"
    );
}
