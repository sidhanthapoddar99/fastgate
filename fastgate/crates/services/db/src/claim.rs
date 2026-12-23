//! An open session that a stop of the run still ends. The stop handler holds a claim on the
//! session until a close succeeds, so a stop that comes while the runner closes, or after it let
//! go of its handle, ends the session once every process of the run is gone. A stop's sweep can
//! kill the `docker` a close asks, so that close fails; the handler then closes again, after the
//! sweep, waiting first for a close under way, and tells what it still could not end.

use fastgate_diag::Diagnostic;
use std::sync::{Arc, Mutex, PoisonError};

/// A session that can be ended, and ended again after a failure, with what is left.
pub trait Close: Send + Sync + 'static {
    fn close(&self) -> Vec<Diagnostic>;

    /// Those of `faults` that the session did not tell before.
    fn news(&self, faults: Vec<Diagnostic>) -> Vec<Diagnostic> {
        faults
    }
}

impl Close for crate::Target {
    fn close(&self) -> Vec<Diagnostic> {
        crate::Target::close(self)
    }

    fn news(&self, faults: Vec<Diagnostic>) -> Vec<Diagnostic> {
        crate::Target::news(self, faults)
    }
}

type Slot<T> = Arc<Mutex<Option<Arc<T>>>>;

/// The runner's handle on an open session.
pub struct Claimed<T: Close> {
    target: Arc<T>,
    claim: Slot<T>,
}

impl<T: Close> Claimed<T> {
    /// The handle, and the work the stop handler runs once the run's processes are gone.
    pub fn new(target: T) -> (Self, impl FnOnce() -> Vec<Diagnostic> + Send + 'static) {
        let target = Arc::new(target);
        let claim: Slot<T> = Arc::new(Mutex::new(Some(Arc::clone(&target))));
        let held = Arc::clone(&claim);
        let at_stop = move || {
            let claimed = lock(&held).clone();
            claimed.map_or_else(Vec::new, |target| target.close())
        };
        (Self { target, claim }, at_stop)
    }

    pub fn target(&self) -> &T {
        &self.target
    }

    /// Ends the session; once that succeeds, the stop handler has nothing left to end. What is
    /// still left and was told before, such as a copy that its case could not drop, is not told
    /// again.
    pub fn close(&self) -> Vec<Diagnostic> {
        let faults = self.target.close();
        if faults.is_empty() {
            lock(&self.claim).take();
        }
        self.target.news(faults)
    }
}

impl<T: Close> Drop for Claimed<T> {
    fn drop(&mut self) {
        // A launcher that lost control of a borrower cannot assume it exited. Its starter
        // recovers the registered fleet after verifying retirement.
        if fastgate_exec::process::owned::launches_blocked() {
            return;
        }
        for fault in self.close() {
            eprintln!("database cleanup failed: {}", fault.cause);
        }
    }
}

/// Tells what a stop could not end, beside the interruption: the run's records stay for a later
/// collection.
pub fn report_after_stop(faults: Vec<Diagnostic>) {
    for line in unfinished(faults) {
        eprintln!("{line}");
    }
}

fn unfinished(faults: Vec<Diagnostic>) -> Vec<String> {
    faults
        .into_iter()
        .map(|fault| {
            format!(
                "database cleanup failed after the stop: {}; the run's records stay, and \
                 `fastgate db gc` ends what is left",
                fault.cause
            )
        })
        .collect()
}

fn lock<V>(slot: &Mutex<V>) -> std::sync::MutexGuard<'_, V> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::codes::db as code;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A session whose first `fails` closes fail, as a close whose `docker` a stop killed.
    struct Session {
        fails: usize,
        closes: Arc<AtomicUsize>,
        ended: Arc<AtomicBool>,
        dropped: Arc<AtomicBool>,
    }

    impl Close for Session {
        fn close(&self) -> Vec<Diagnostic> {
            if self.closes.fetch_add(1, Ordering::SeqCst) < self.fails {
                return vec![Diagnostic::error(&code::DROP_FAILED, "inspect killed")];
            }
            self.ended.store(true, Ordering::SeqCst);
            Vec::new()
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    fn session(fails: usize) -> (Session, Arc<AtomicUsize>, Arc<AtomicBool>, Arc<AtomicBool>) {
        let (closes, ended, dropped) = Default::default();
        let s = Session {
            fails,
            closes: Arc::clone(&closes),
            ended: Arc::clone(&ended),
            dropped: Arc::clone(&dropped),
        };
        (s, closes, ended, dropped)
    }

    #[test]
    fn a_stop_ends_a_session_whose_runner_let_go_after_its_closes_failed() {
        let (target, closes, ended, dropped) = session(2);
        let (handle, at_stop) = Claimed::new(target);
        assert!(!handle.close().is_empty(), "the runner's close was killed");
        drop(handle);
        assert_eq!(
            closes.load(Ordering::SeqCst),
            2,
            "the handle's own retry ran"
        );
        assert!(
            !dropped.load(Ordering::SeqCst),
            "the stop handler still holds the session"
        );
        assert!(at_stop().is_empty(), "the close after the sweep ends it");
        assert!(ended.load(Ordering::SeqCst));
    }

    #[test]
    fn a_closed_session_leaves_the_stop_nothing_to_do() {
        let (target, closes, _, dropped) = session(0);
        let (handle, at_stop) = Claimed::new(target);
        assert!(handle.close().is_empty());
        drop(handle);
        assert!(
            dropped.load(Ordering::SeqCst),
            "nothing holds an ended session"
        );
        assert!(at_stop().is_empty());
        assert_eq!(
            closes.load(Ordering::SeqCst),
            2,
            "the stop closed nothing again"
        );
    }

    #[test]
    fn what_a_stop_still_cannot_end_is_told_with_its_recovery() {
        let (target, _, ended, _) = session(usize::MAX);
        let (handle, at_stop) = Claimed::new(target);
        drop(handle);
        let lines = unfinished(at_stop());
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("inspect killed") && lines[0].contains("fastgate db gc"));
        assert!(!ended.load(Ordering::SeqCst));
    }
}
