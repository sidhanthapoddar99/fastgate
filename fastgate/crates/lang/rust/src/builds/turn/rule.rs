//! The rule that keeps a run from waiting for itself: whoever holds the build turn or memory waits
//! for no slot, no lock, no more memory and no place in line, on success, error, retry or cancel.
//! It may wait for a process that already runs, because that process needs nothing more to end.
//!
//! Every such wait calls [`waits`] first. A debug build, which the tests run, stops there when the
//! thread holds a grant. A release build checks nothing. A grant that one thread asks for and
//! another uses belongs to neither between the two.

#[cfg(debug_assertions)]
use {
    fastgate_base::sync::lock,
    std::collections::HashMap,
    std::sync::Mutex,
    std::thread::{ThreadId, current},
};

/// How many grants each thread holds.
#[cfg(debug_assertions)]
static HELD: Mutex<Option<HashMap<ThreadId, usize>>> = Mutex::new(None);

/// One grant's entry, for as long as it is held.
#[derive(Debug)]
pub(super) struct Holding {
    /// `None` between the thread that asked for the grant and the one that uses it.
    #[cfg(debug_assertions)]
    thread: Option<ThreadId>,
}

impl Holding {
    pub(super) fn here() -> Self {
        #[cfg(debug_assertions)]
        {
            let thread = current().id();
            *lock(&HELD)
                .get_or_insert_default()
                .entry(thread)
                .or_default() += 1;
            Self {
                thread: Some(thread),
            }
        }
        #[cfg(not(debug_assertions))]
        Self {}
    }

    /// This thread hands the grant on, and holds it no more.
    pub(super) fn pass(&mut self) {
        #[cfg(debug_assertions)]
        self.release();
    }

    #[cfg(debug_assertions)]
    fn release(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        let mut held = lock(&HELD);
        let held = held.get_or_insert_default();
        if let Some(count) = held.get_mut(&thread) {
            *count -= 1;
            if *count == 0 {
                held.remove(&thread);
            }
        }
    }
}

#[cfg(debug_assertions)]
impl Drop for Holding {
    fn drop(&mut self) {
        self.release();
    }
}

/// This thread is about to wait for `what`, which another part of its run may hold.
#[track_caller]
pub(crate) fn waits(what: &str) {
    #[cfg(debug_assertions)]
    {
        let holds = lock(&HELD)
            .as_ref()
            .is_some_and(|held| held.contains_key(&current().id()));
        assert!(
            !holds,
            "waits for {what} while it holds the build turn or memory"
        );
    }
    #[cfg(not(debug_assertions))]
    let _ = what;
}
