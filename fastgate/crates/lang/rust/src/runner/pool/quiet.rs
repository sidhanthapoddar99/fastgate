//! A gate that keeps a target's native processes apart from its Cargo command's retirement. Cases
//! and listings that start while Cargo still builds run in the same process tree as Cargo, and
//! once Cargo exits the target proves that whole tree retired. So before that proof no new early
//! case or listing starts, and the proof waits until the running ones have ended.

use fastgate_base::sync::lock;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

#[derive(Default)]
pub(in crate::runner) struct Quiet {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    paused: bool,
    active: usize,
}

/// One case or listing that runs while the gate is open. The gate cannot close fully until it
/// ends.
pub(in crate::runner) struct Active<'q>(&'q Quiet);

/// The closed gate. It opens again when this ends.
pub(in crate::runner) struct Closed<'q>(&'q Quiet);

impl Quiet {
    /// Counts one more running case or listing, or `None` while the gate is closed.
    pub(in crate::runner) fn enter(&self) -> Option<Active<'_>> {
        let mut state = self.state();
        if state.paused {
            return None;
        }
        state.active += 1;
        Some(Active(self))
    }

    pub(in crate::runner) fn paused(&self) -> bool {
        self.state().paused
    }

    /// Closes the gate and waits until nothing that entered still runs, or until `deadline`.
    /// Gives the closed gate and whether everything ended.
    pub(in crate::runner) fn close(&self, deadline: Instant) -> (Closed<'_>, bool) {
        let mut state = self.state();
        state.paused = true;
        while state.active > 0 {
            let Some(wait) = deadline.checked_duration_since(crate::runner::clock::now()) else {
                break;
            };
            state = self
                .changed
                .wait_timeout(state, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let quiet = state.active == 0;
        drop(state);
        (Closed(self), quiet)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.active -= 1;
        drop(state);
        self.0.changed.notify_all();
    }
}

impl Drop for Closed<'_> {
    fn drop(&mut self) {
        self.0.state().paused = false;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_closed_gate_admits_nothing_until_it_opens_again() {
        let quiet = Quiet::default();
        let (closed, ended) = quiet.close(Instant::now());
        assert!(ended);
        assert!(quiet.paused());
        assert!(quiet.enter().is_none());
        drop(closed);
        assert!(quiet.enter().is_some());
    }

    #[test]
    fn closing_waits_for_what_runs_and_stops_at_the_deadline() {
        let quiet = Quiet::default();
        let active = quiet.enter().unwrap();
        let (closed, ended) = quiet.close(Instant::now() + Duration::from_millis(30));
        assert!(!ended);
        drop(closed);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                drop(active);
            });
            let (_closed, ended) = quiet.close(Instant::now() + Duration::from_secs(10));
            assert!(ended);
        });
    }
}
