//! One target's cases that wait for a slot: a recent failure first, then the longest recorded
//! case, then the order they were added. Cases can arrive while others run, until it is closed.

use fastgate_run::case::CaseId;
use fastgate_run::contract::CasePriority;
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What a case's history says of when it should start: a recent failure, then its long time.
type Rank = (bool, Option<Duration>);

/// A case the queue holds, named by its ID.
pub(in crate::runner) trait Named: Clone {
    fn id(&self) -> &CaseId;
}

impl Named for std::sync::Arc<crate::runner::harness::Case> {
    fn id(&self) -> &CaseId {
        &self.id
    }
}

pub(in crate::runner) struct Queue<'q, T> {
    state: Mutex<State<T>>,
    changed: Condvar,
    history: BTreeMap<&'q CaseId, Rank>,
}

struct State<T> {
    waiting: BinaryHeap<Waiting<T>>,
    open: bool,
    stopped: bool,
    added: u64,
}

struct Waiting<T> {
    rank: Rank,
    added: Reverse<u64>,
    case: T,
}

impl<T> PartialEq for Waiting<T> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl<T> Eq for Waiting<T> {}

impl<T> PartialOrd for Waiting<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Waiting<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.rank, self.added).cmp(&(other.rank, other.added))
    }
}

impl<'q, T: Named> Queue<'q, T> {
    /// An empty queue, open for cases, ranked by `history`.
    pub(in crate::runner) fn open(history: &'q [CasePriority]) -> Self {
        Self {
            state: Mutex::new(State {
                waiting: BinaryHeap::new(),
                open: true,
                stopped: false,
                added: 0,
            }),
            changed: Condvar::new(),
            history: history
                .iter()
                .map(|entry| (&entry.case, (entry.last_failed, entry.p95)))
                .collect(),
        }
    }

    /// Adds cases in their inventory order.
    pub(in crate::runner) fn add(&self, cases: impl IntoIterator<Item = T>) {
        let mut state = self.state();
        for case in cases {
            let rank = self.history.get(case.id()).copied().unwrap_or_default();
            let added = Reverse(state.added);
            state.added += 1;
            state.waiting.push(Waiting { rank, added, case });
        }
        self.changed.notify_all();
    }

    /// No case is added after this.
    pub(in crate::runner) fn close(&self) {
        let mut state = self.state();
        state.open = false;
        self.changed.notify_all();
    }

    /// No case is claimed after this. `true` for the first stop.
    pub(in crate::runner) fn stop(&self) -> bool {
        let mut state = self.state();
        let first = !std::mem::replace(&mut state.stopped, true);
        self.changed.notify_all();
        first
    }

    /// The next case, when one waits now.
    pub(in crate::runner) fn claim(&self) -> Option<T> {
        let mut state = self.state();
        let case = self.take(&mut state);
        self.changed.notify_all();
        case
    }

    /// The next case, waiting while the queue is open and empty, until `deadline`. `None` once it
    /// is closed and empty, stopped, or the deadline came.
    pub(in crate::runner) fn claim_wait(&self, deadline: Instant) -> Option<T> {
        let mut state = self.state();
        loop {
            if let Some(case) = self.take(&mut state) {
                self.changed.notify_all();
                return Some(case);
            }
            if state.stopped || !state.open {
                return None;
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    /// Drops the waiting cases `keep` refuses.
    pub(in crate::runner) fn retain(&self, keep: impl Fn(&T) -> bool) {
        let mut state = self.state();
        state.waiting.retain(|waiting| keep(&waiting.case));
        self.changed.notify_all();
    }

    /// Whether the queue was stopped.
    pub(in crate::runner) fn stopped(&self) -> bool {
        self.state().stopped
    }

    /// Whether a case waits for a slot now.
    pub(in crate::runner) fn has_waiting(&self) -> bool {
        let state = self.state();
        !state.stopped && !state.waiting.is_empty()
    }

    /// Whether no case can be claimed again: stopped, or closed with none waiting.
    pub(in crate::runner) fn finished(&self) -> bool {
        let state = self.state();
        state.stopped || !state.open && state.waiting.is_empty()
    }

    fn take(&self, state: &mut State<T>) -> Option<T> {
        if state.stopped {
            return None;
        }
        state.waiting.pop().map(|waiting| waiting.case)
    }

    fn state(&self) -> MutexGuard<'_, State<T>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Named for &CaseId {
        fn id(&self) -> &CaseId {
            self
        }
    }

    fn drained<'a>(queue: &Queue<'_, &'a CaseId>) -> Vec<&'a CaseId> {
        std::iter::from_fn(|| queue.claim()).collect()
    }

    #[test]
    fn a_recent_failure_precedes_a_slow_pass_and_ties_keep_inventory_order() {
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| CaseId(name.into()));
        let priors = [
            CasePriority {
                case: b.clone(),
                last_failed: true,
                p95: Some(Duration::from_secs(1)),
            },
            CasePriority {
                case: d.clone(),
                last_failed: false,
                p95: Some(Duration::from_secs(8)),
            },
        ];
        let queue = Queue::open(&priors);
        queue.add([&a, &b, &c, &d]);
        assert_eq!(drained(&queue), [&b, &d, &a, &c]);
    }

    #[test]
    fn a_case_added_later_still_starts_by_its_rank() {
        let [short, long, later] = ["short", "long", "later"].map(|name| CaseId(name.into()));
        let priors = [CasePriority {
            case: later.clone(),
            last_failed: false,
            p95: Some(Duration::from_secs(9)),
        }];
        let queue = Queue::open(&priors);
        queue.add([&short, &long]);
        assert_eq!(queue.claim(), Some(&short));
        queue.add([&later]);
        assert_eq!(drained(&queue), [&later, &long]);
    }

    #[test]
    fn an_open_queue_waits_and_a_closed_or_stopped_one_ends() {
        let a = CaseId("a".into());
        let queue = Queue::open(&[]);
        let soon = Instant::now() + Duration::from_millis(30);
        assert_eq!(queue.claim_wait(soon), None, "the deadline ends the wait");
        assert!(!queue.finished());
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| queue.claim_wait(Instant::now() + Duration::from_secs(30)));
            std::thread::sleep(Duration::from_millis(20));
            queue.add([&a]);
            assert_eq!(waiter.join().expect("waiter"), Some(&a));
        });
        queue.close();
        assert!(queue.finished());
        assert_eq!(
            queue.claim_wait(Instant::now() + Duration::from_secs(30)),
            None
        );
        let stopped = Queue::open(&[]);
        stopped.add([&a]);
        assert!(stopped.has_waiting());
        assert!(stopped.stop());
        assert!(!stopped.stop(), "only the first stop counts");
        assert!(stopped.finished() && !stopped.has_waiting());
        assert_eq!(stopped.claim(), None);
    }
}
