//! Polling a condition until it holds or a deadline passes, which every backend's retirement
//! uses.

use std::time::{Duration, Instant};

/// Polls `done` every 20 ms until it holds or `limit` passes; whether it held.
pub fn wait(limit: Duration, done: impl FnMut() -> bool) -> bool {
    wait_until(Instant::now() + limit, Duration::from_millis(20), done)
}

/// Polls `done` every `step` until it holds or the deadline passes.
pub fn wait_until(deadline: Instant, step: Duration, mut done: impl FnMut() -> bool) -> bool {
    loop {
        if done() {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        #[cfg(target_os = "linux")]
        if crate::process::placing::nap(remaining).is_none() {
            return false;
        }
        fastgate_base::trace::record_poll_wakeup();
        std::thread::sleep(step.min(remaining));
    }
}
