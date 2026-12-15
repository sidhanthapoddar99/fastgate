//! One target's cases that wait for a slot: a recent failure first, then the cases of the packages
//! the change edits, then the longest recorded case, then the order they were added. Cases can
//! arrive while others run, until it is closed.

use fastgate_base::sync::lock;
use fastgate_run::case::CaseId;
use fastgate_run::contract::CasePriority;
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What a case's history says of when it should start: a recent failure, then its long time.
type Recorded = (bool, Option<Duration>);

/// When a case should start: a recent failure, then whether its package holds an edit, then its
/// long time.
type Rank = (bool, bool, Option<Duration>);

/// A case the queue holds, named by its ID and the test binary that runs it.
pub(in crate::runner) trait Named: Clone {
    fn id(&self) -> &CaseId;
    fn binary(&self) -> &str;
    /// The folder of the package whose program runs the case.
    fn folder(&self) -> &Path;
}

impl Named for std::sync::Arc<crate::runner::harness::Case> {
    fn id(&self) -> &CaseId {
        &self.id
    }

    fn binary(&self) -> &str {
        &self.binary.id
    }

    fn folder(&self) -> &Path {
        &self.binary.cwd
    }
}

pub(in crate::runner) struct Queue<'q, T> {
    state: Mutex<State<T>>,
    changed: Condvar,
    history: BTreeMap<&'q CaseId, Recorded>,
    /// The folders of the packages the change edits.
    edited: Option<&'q BTreeSet<PathBuf>>,
}

struct State<T> {
    waiting: BinaryHeap<Waiting<T>>,
    /// Cases added per `(binary, rank)` so each binary gets `first_rounds` interleaved turns even
    /// if its cases arrive across multiple `add` calls or link late.
    seen: BTreeMap<(String, Rank), usize>,
    first_rounds: usize,
    open: bool,
    stopped: bool,
    added: u64,
}

struct Waiting<T> {
    rank: Rank,
    /// `Some(Reverse(round))` for a binary's first `first_rounds` cases at this rank, `None`
    /// after those rounds so remaining cases drain in original inventory order.
    first_round: Option<Reverse<usize>>,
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
        (self.rank, self.first_round, self.added).cmp(&(other.rank, other.first_round, other.added))
    }
}

impl<'q, T: Named> Queue<'q, T> {
    /// An empty queue, open for cases, interleaving one case per binary for `first_rounds`
    /// whenever cases share the same history rank.
    pub(in crate::runner) fn open(history: &'q [CasePriority], first_rounds: usize) -> Self {
        Self {
            state: Mutex::new(State {
                waiting: BinaryHeap::new(),
                seen: BTreeMap::new(),
                first_rounds: first_rounds.max(1),
                open: true,
                stopped: false,
                added: 0,
            }),
            changed: Condvar::new(),
            history: history
                .iter()
                .map(|entry| (&entry.case, (entry.last_failed, entry.p95)))
                .collect(),
            edited: None,
        }
    }

    /// Starts the cases of the packages in `folders` before the others of the same failure rank,
    /// because an edit most often breaks its own package's tests. It only orders.
    pub(in crate::runner) fn edited(mut self, folders: &'q BTreeSet<PathBuf>) -> Self {
        self.edited = Some(folders).filter(|folders| !folders.is_empty());
        self
    }

    fn rank(&self, case: &T) -> Rank {
        let (failed, long) = self.history.get(case.id()).copied().unwrap_or_default();
        let edited = self
            .edited
            .is_some_and(|folders| folders.contains(case.folder()));
        (failed, edited, long)
    }

    /// The long time the case's history records, when it has passed before.
    pub(in crate::runner) fn recorded(&self, case: &CaseId) -> Option<Duration> {
        self.history.get(case)?.1
    }

    /// Adds cases in their inventory order.
    pub(in crate::runner) fn add(&self, cases: impl IntoIterator<Item = T>) {
        let mut state = self.state();
        let first_rounds = state.first_rounds;
        for case in cases {
            let rank = self.rank(&case);
            let count = state
                .seen
                .entry((case.binary().to_owned(), rank))
                .or_insert(0);
            let round = *count;
            *count += 1;
            let first_round = (round < first_rounds).then_some(Reverse(round));
            let added = Reverse(state.added);
            state.added += 1;
            state.waiting.push(Waiting {
                rank,
                first_round,
                added,
                case,
            });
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

    /// Drops the waiting cases `keep` refuses and resets round counters for any `reset_binaries`
    /// whose stale early cases are being replaced.
    pub(in crate::runner) fn retain(&self, keep: impl Fn(&T) -> bool, reset_binaries: &[&str]) {
        let mut state = self.state();
        state.waiting.retain(|waiting| keep(&waiting.case));
        if !reset_binaries.is_empty() {
            state
                .seen
                .retain(|(bin, _), _| !reset_binaries.contains(&bin.as_str()));
        }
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
        lock(&self.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Named for &CaseId {
        fn id(&self) -> &CaseId {
            self
        }

        fn binary(&self) -> &str {
            self.0.split_once(' ').map_or(self.0.as_str(), |(b, _)| b)
        }

        fn folder(&self) -> &Path {
            Path::new(self.binary())
        }
    }

    fn drained<'a>(queue: &Queue<'_, &'a CaseId>) -> Vec<&'a CaseId> {
        std::iter::from_fn(|| queue.claim()).collect()
    }

    fn bin_cases(binary: &str, count: usize) -> Vec<CaseId> {
        (0..count)
            .map(|i| CaseId(format!("{binary} c{i:03}")))
            .collect()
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
        let queue = Queue::open(&priors, 1);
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
        let queue = Queue::open(&priors, 1);
        queue.add([&short, &long]);
        assert_eq!(queue.claim(), Some(&short));
        queue.add([&later]);
        assert_eq!(drained(&queue), [&later, &long]);
    }

    #[test]
    fn an_open_queue_waits_and_a_closed_or_stopped_one_ends() {
        let a = CaseId("a".into());
        let queue = Queue::open(&[], 1);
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
        let stopped = Queue::open(&[], 1);
        stopped.add([&a]);
        assert!(stopped.has_waiting());
        assert!(stopped.stop());
        assert!(!stopped.stop(), "only the first stop counts");
        assert!(stopped.finished() && !stopped.has_waiting());
        assert_eq!(stopped.claim(), None);
    }

    #[test]
    fn first_rounds_interleave_one_case_per_binary_for_pool_slots() {
        let a = bin_cases("bin_a", 100);
        let b = bin_cases("bin_b", 5);
        let c = bin_cases("bin_c", 1);
        let queue = Queue::open(&[], 4);
        queue.add(a.iter().chain(b.iter()).chain(c.iter()));
        let got = drained(&queue);
        // Round 0: one case from each binary in order.
        assert_eq!(&got[0..3], &[&a[0], &b[0], &c[0]]);
        // Rounds 1..3: remaining binaries take turns up to 4 rounds total.
        assert_eq!(&got[3..9], &[&a[1], &b[1], &a[2], &b[2], &a[3], &b[3]]);
        // After the 4 first rounds, remaining cases drain in original inventory order.
        let mut rest: Vec<&CaseId> = a[4..].iter().collect();
        rest.push(&b[4]);
        assert_eq!(&got[9..], rest.as_slice());
    }

    #[test]
    fn recent_failure_starts_before_every_first_round_case() {
        let a = bin_cases("bin_a", 10);
        let b = bin_cases("bin_b", 5);
        let c = bin_cases("bin_c", 2);
        let priors = [CasePriority {
            case: a[7].clone(),
            last_failed: true,
            p95: None,
        }];
        let queue = Queue::open(&priors, 4);
        queue.add(a.iter().chain(b.iter()));
        assert_eq!(queue.claim(), Some(&a[7]));
        // Even a late-linked binary's round-0 case stays behind a waiting recent failure.
        let priors2 = [CasePriority {
            case: b[4].clone(),
            last_failed: true,
            p95: None,
        }];
        let queue2 = Queue::open(&priors2, 4);
        queue2.add(a.iter().chain(b.iter()));
        queue2.add(c.iter());
        assert_eq!(queue2.claim(), Some(&b[4]));
        assert_eq!(queue2.claim(), Some(&a[0]));
        assert_eq!(queue2.claim(), Some(&b[0]));
        assert_eq!(queue2.claim(), Some(&c[0]));
    }

    #[test]
    fn an_edited_packages_cases_start_after_a_recent_failure_and_before_longer_ones() {
        let far = bin_cases("far", 2);
        let near = bin_cases("near", 2);
        let failed = bin_cases("failed", 1);
        let priors = [
            CasePriority {
                case: far[1].clone(),
                last_failed: false,
                p95: Some(Duration::from_secs(30)),
            },
            CasePriority {
                case: failed[0].clone(),
                last_failed: true,
                p95: None,
            },
        ];
        let edited = BTreeSet::from([PathBuf::from("near")]);
        let queue = Queue::open(&priors, 1).edited(&edited);
        queue.add(far.iter().chain(&near).chain(&failed));
        let got = drained(&queue);
        assert_eq!(got, [&failed[0], &near[0], &near[1], &far[1], &far[0]]);
    }

    #[test]
    fn with_no_edited_package_the_order_is_the_recorded_one() {
        let far = bin_cases("far", 2);
        let near = bin_cases("near", 2);
        let priors = [CasePriority {
            case: far[1].clone(),
            last_failed: false,
            p95: Some(Duration::from_secs(30)),
        }];
        let none = BTreeSet::new();
        let plain = Queue::open(&priors, 1);
        let empty = Queue::open(&priors, 1).edited(&none);
        for queue in [&plain, &empty] {
            queue.add(far.iter().chain(&near));
        }
        assert_eq!(drained(&plain), drained(&empty));
        let queue = Queue::open(&priors, 1).edited(&none);
        queue.add(far.iter().chain(&near));
        assert_eq!(drained(&queue)[0], &far[1]);
    }

    #[test]
    fn late_linked_binary_starts_its_first_case_before_remaining_first_binary_cases() {
        let a = bin_cases("bin_a", 20);
        let b = bin_cases("bin_b", 5);
        let queue = Queue::open(&[], 4);
        queue.add(a.iter());
        // Claim past all 4 first rounds of binary A into its tail (`a[4], a[5]`).
        for expected in &a[0..6] {
            assert_eq!(queue.claim(), Some(expected));
        }
        // Binary B links late: its 4 first-round cases jump ahead of `a[6..20]`.
        queue.add(b.iter());
        let rest = drained(&queue);
        assert_eq!(&rest[0..4], &[&b[0], &b[1], &b[2], &b[3]]);
        assert_eq!(rest[4], &a[6]);
        assert_eq!(rest.last().copied(), Some(&b[4]));
    }

    #[test]
    fn same_history_and_inventory_produce_identical_total_order() {
        let a = bin_cases("bin_a", 12);
        let b = bin_cases("bin_b", 6);
        let c = bin_cases("bin_c", 3);
        let priors = [
            CasePriority {
                case: b[3].clone(),
                last_failed: true,
                p95: Some(Duration::from_millis(50)),
            },
            CasePriority {
                case: a[9].clone(),
                last_failed: false,
                p95: Some(Duration::from_secs(5)),
            },
        ];
        let run_once = || {
            let q = Queue::open(&priors, 4);
            q.add(a.iter().chain(b.iter().chain(c.iter())));
            drained(&q)
        };
        assert_eq!(run_once(), run_once());
    }
}
