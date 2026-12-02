//! Admission and retirement of the capture tasks owned by one runner.

use fastgate_process::process::capture::Failed;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Active {
    state: Mutex<State>,
    retired: Condvar,
}

#[derive(Default)]
struct State {
    closed: bool,
    running: usize,
}

impl Active {
    pub(super) fn enter(&self) -> Result<Claim<'_>, Failed> {
        let mut state = self.lock();
        if state.closed {
            return Err(Failed::Incomplete(
                "the target closed while a capture was queued".into(),
            ));
        }
        state.running += 1;
        Ok(Claim(self))
    }

    pub(super) fn close(&self, grace: Duration) -> Result<(), Failed> {
        let mut state = self.lock();
        state.closed = true;
        let (state, _) = self
            .retired
            .wait_timeout_while(state, grace, |state| state.running != 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.running != 0 {
            return Err(Failed::Incomplete(format!(
                "{} capture worker(s) did not retire before the cleanup deadline",
                state.running
            )));
        }
        Ok(())
    }

    pub(super) fn refuse(&self) {
        self.lock().closed = true;
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub(super) struct Claim<'a>(&'a Active);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.running -= 1;
        if state.running == 0 {
            self.0.retired.notify_all();
        }
    }
}
