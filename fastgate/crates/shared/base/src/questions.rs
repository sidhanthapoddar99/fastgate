//! Questions to other programs, such as `git ls-files`, that run in a thread of their own beside
//! what this process does next. A capture without a cgroup counts each child of this process as part
//! of its tree. So it waits until no question is left, before it starts its program and before it
//! looks at what the program left behind. A question waits for no capture, so that wait always ends.

use crate::sync::lock;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

static OPEN: Mutex<usize> = Mutex::new(0);
static ENDED: Condvar = Condvar::new();

struct Open;

impl Open {
    fn new() -> Self {
        *lock(&OPEN) += 1;
        Self
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        *lock(&OPEN) -= 1;
        ENDED.notify_all();
    }
}

/// Runs `question` in a thread. It counts from here on, before the thread begins, so a capture that
/// comes next cannot miss it. When there is no thread to be had, it is dropped.
pub fn beside(question: impl FnOnce() + Send + 'static) {
    let open = Open::new();
    let _ = std::thread::Builder::new().spawn(move || {
        let _open = open;
        question();
    });
}

/// Waits until no question is left, for `within` at most.
pub fn ended(within: Duration) {
    drop(ENDED.wait_timeout_while(lock(&OPEN), within, |open| *open > 0));
}
