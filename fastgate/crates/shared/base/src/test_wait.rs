//! How a test waits for what another program or another thread does.
//!
//! How soon that comes says how busy the machine is, and nothing about fastgate. So a test names
//! what it waits for and leaves the time to one limit for all, which only a program that hangs
//! reaches. A test about a limit of fastgate itself has a number of its own.

use std::time::{Duration, Instant};

/// How long a test waits before it calls a program hung. It fits below the cap of one case, so the
/// test itself still says what did not come.
pub const HUNG: Duration = Duration::from_mins(5);

/// How long a test waits between two looks.
pub const LOOK: Duration = Duration::from_millis(10);

/// Waits until `what` holds.
#[track_caller]
pub fn until(what: &str, mut holds: impl FnMut() -> bool) {
    once(|| holds().then_some(()).ok_or(what));
}

/// Waits until `look` finds something, and gives it. Until then `look` says what is missing.
#[track_caller]
pub fn once<T, W: std::fmt::Display>(mut look: impl FnMut() -> Result<T, W>) -> T {
    let began = Instant::now();
    loop {
        match look() {
            Ok(found) => return found,
            Err(missing) => assert!(began.elapsed() < HUNG, "waited {HUNG:?} for: {missing}"),
        }
        std::thread::sleep(LOOK);
    }
}
