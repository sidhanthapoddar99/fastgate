//! The cases of one target that wait, in the order of the whole run ([`Next`]): those that failed the
//! last time, then those that no run has timed, then the longest. Cases can arrive while others run,
//! until the queue closes.

use crate::builds::turn::{Next, Takes};
use fastgate_base::sync::lock;
use fastgate_run::case::CaseId;
use fastgate_run::contract::CasePriority;
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// The last outcome and the long passing time of one case.
type Recorded = (bool, Option<Duration>);

/// Where a case stands in the run, with edits breaking ties.
type Rank = (Next, bool);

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
    /// Held by whoever chooses what the target starts next.
    choice: Mutex<()>,
    history: BTreeMap<&'q CaseId, Recorded>,
    /// The folders of the packages the change edits.
    edited: Option<&'q BTreeSet<PathBuf>>,
}

/// The right to choose the case that starts next, which one caller has at a time. The slot that is
/// asked for the case [`Choice::next`] names is so the slot of the case [`Choice::claim`] gives: two
/// callers never win two slots with the same long case.
pub(in crate::runner) struct Choice<'c, 'q, T> {
    queue: &'c Queue<'q, T>,
    _only: MutexGuard<'c, ()>,
}

impl<T: Named> Choice<'_, '_, T> {
    /// Where the case that waits first stands in the run, when one waits.
    pub(in crate::runner) fn next(&self) -> Option<Next> {
        let state = self.queue.state();
        let first = state.waiting.peek().filter(|_| !state.stopped);
        first.map(|waiting| waiting.rank.0)
    }

    /// That case, when it still waits. It runs until [`Queue::ended`].
    pub(in crate::runner) fn claim(self) -> Option<T> {
        let mut state = self.queue.state();
        if state.stopped {
            return None;
        }
        let case = state.waiting.pop()?.case;
        state.running.push(case.id().clone());
        Some(case)
    }
}

struct State<T> {
    waiting: BinaryHeap<Waiting<T>>,
    /// The cases that were claimed and have not ended.
    running: Vec<CaseId>,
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
                running: Vec::new(),
                seen: BTreeMap::new(),
                first_rounds: first_rounds.max(1),
                open: true,
                stopped: false,
                added: 0,
            }),
            choice: Mutex::new(()),
            history: history
                .iter()
                .map(|entry| (&entry.case, (entry.last_failed, entry.p95)))
                .collect(),
            edited: None,
        }
    }

    /// Starts the cases of the packages in `folders` first among ties on time and failure,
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
        let millis = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        let takes = long.map_or(Takes::Unknown, |time| Takes::Millis(millis(time)));
        (Next::Case { failed, takes }, edited)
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
    }

    /// No case is added after this.
    pub(in crate::runner) fn close(&self) {
        let mut state = self.state();
        state.open = false;
    }

    /// No case is claimed after this. `true` for the first stop.
    pub(in crate::runner) fn stop(&self) -> bool {
        !std::mem::replace(&mut self.state().stopped, true)
    }

    /// Waits until nobody else chooses, and then chooses what starts next.
    pub(in crate::runner) fn choose(&self) -> Choice<'_, 'q, T> {
        Choice {
            queue: self,
            _only: lock(&self.choice),
        }
    }

    /// The claimed `case` runs no more.
    pub(in crate::runner) fn ended(&self, case: &CaseId) {
        let mut state = self.state();
        if let Some(at) = state.running.iter().position(|id| id == case) {
            state.running.swap_remove(at);
        }
    }

    /// The long time of each case that waits or runs, when its history records one.
    pub(in crate::runner) fn times_left(&self) -> Vec<Option<Duration>> {
        let state = self.state();
        let waiting = state.waiting.iter().map(|waiting| waiting.case.id());
        let left = waiting.chain(&state.running);
        left.map(|id| self.recorded(id)).collect()
    }

    /// Whether a case waits or runs, and nothing stopped the queue.
    pub(in crate::runner) fn has_cases(&self) -> bool {
        let state = self.state();
        !state.stopped && !(state.waiting.is_empty() && state.running.is_empty())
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

    fn state(&self) -> MutexGuard<'_, State<T>> {
        lock(&self.state)
    }
}

#[cfg(test)]
mod tests;
