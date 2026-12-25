//! A fresh copy of a service for each test of a group. The copies are made ahead of the tests and
//! beside them, from the moment the group starts, so a test seldom waits for one.
mod hands;
use super::{Fresh, Hold, place::Places};
use crate::process::clock;
use crate::session::resources::{Batch, ResourceFault, Session, Workers};
use fastgate_base::{fs::flock::FileLock, sync::lock};
use fastgate_resources::Entry;
use fastgate_workspace::config::keys::service::ServiceDef;
use hands::Hand;
pub(in crate::session) use hands::beside;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How long the end of a copy may take when the time of the tests is over.
const ENDING: Duration = Duration::from_secs(60);

/// How long a group makes none ahead after it found the service's stock full.
const FULL: Duration = Duration::from_millis(50);

/// The copies of one service that a group of tests takes, one for each test.
pub(in crate::session::resources) struct Shelf {
    pub(in crate::session::resources) name: String,
    /// How many of the group's tests can start at once.
    width: u32,
    /// When the time of the tests is over, on their target's clock.
    deadline: Mutex<Instant>,
    capture: Arc<Session>,
    state: Mutex<State>,
    changed: Condvar,
    over: AtomicBool,
}

#[derive(Default)]
struct State {
    open: Option<Arc<Open>>,
    /// The services that this one depends on, held as long.
    before: Vec<Entry>,
    /// Whether a command may still run.
    unsure: bool,
    opening: bool,
    ready: VecDeque<Ready>,
    making: u32,
    /// Until when no copy is made ahead, because the service has enough of them.
    full: Option<Instant>,
    /// The tests that wait for a copy now.
    waiting: u32,
    /// The tests that will still ask, when somebody said how many there are.
    left: Option<u32>,
    ahead: u32,
    used: VecDeque<Fresh>,
    /// Why there are no more copies, and whether a test told it already.
    fault: Option<ResourceFault>,
    told: bool,
    /// What went wrong when copies ended.
    late: Vec<ResourceFault>,
    waited: Duration,
}

/// A copy made ahead keeps its place in the service's stock until a test takes it.
struct Ready {
    copy: Fresh,
    _stock: Option<FileLock>,
}

/// The running service, as the group's hands use it.
struct Open {
    /// Holds the service for the group, with the files of its copies.
    hold: Hold,
    places: Places,
    /// The copies that may wait for a test, over all groups and runs.
    stock: Places,
}

/// A copy in the hands of one test, with its place at the service.
pub(in crate::session::resources) struct Taken {
    copy: Fresh,
    pub(in crate::session::resources) exports: super::Env,
    _places: Vec<FileLock>,
}

enum Work {
    Open,
    /// So many copies, of which some are for tests that wait already.
    Make(u32, u32),
    End(Fresh),
}

impl State {
    /// How many copies to begin now.
    fn wanted(&self) -> u32 {
        let ahead = if self.full.is_some() { 0 } else { self.ahead };
        let left = self.left.map_or(ahead, |left| left.min(ahead));
        let there = u32::try_from(self.ready.len()).unwrap_or(u32::MAX);
        left.max(self.waiting)
            .saturating_sub(there.saturating_add(self.making))
    }

    /// How many of the copies to begin now are for tests that wait already.
    fn missing(&self) -> u32 {
        let there = u32::try_from(self.ready.len()).unwrap_or(u32::MAX);
        self.waiting
            .saturating_sub(there.saturating_add(self.making))
    }

    fn make(&mut self, count: u32) -> Option<Work> {
        let missing = self.missing().min(count);
        self.making += count;
        Some(Work::Make(count, missing))
    }

    /// Earlier runs had this many tests, or none when nobody knows. No more copies are made ahead
    /// than that until somebody says how many tests there are now.
    fn usual(&mut self, tests: usize) {
        if tests > 0 {
            self.ahead = self.ahead.min(tests.try_into().unwrap_or(u32::MAX));
        }
    }

    /// The next thing to do. Ends wait while copies are missing, but for one hand.
    fn next(&mut self, over: bool, several: bool) -> Option<Work> {
        if self.open.is_none() {
            if over || self.opening || self.fault.is_some() {
                return None;
            }
            self.opening = true;
            return Some(Work::Open);
        }
        self.full = self.full.filter(|until| Instant::now() < *until);
        let wanted = match over || self.fault.is_some() {
            true => 0,
            false => self.wanted(),
        };
        let first = self.making == 0 || self.waiting > self.making;
        if wanted > 0 && first {
            return self.make(if several { wanted } else { 1 });
        }
        if let Some(copy) = self.used.pop_front() {
            return Some(Work::End(copy));
        }
        if wanted > 0 && !several {
            return self.make(1);
        }
        None
    }

    fn done(&self) -> bool {
        self.used.is_empty() && self.ready.is_empty() && self.making == 0 && !self.opening
    }
}

impl Shelf {
    pub(in crate::session::resources) fn new(
        name: &str,
        width: u32,
        until: Instant,
        capture: Arc<Session>,
    ) -> Self {
        let state = State {
            ahead: width,
            ..State::default()
        };
        Self {
            name: name.to_owned(),
            width,
            deadline: (clock::now() + until.saturating_duration_since(Instant::now())).into(),
            capture,
            state: Mutex::new(state),
            changed: Condvar::new(),
            over: AtomicBool::new(false),
        }
    }

    fn until(&self) -> Instant {
        clock::real(*lock(&self.deadline))
    }

    /// Gives the tests so much more time.
    fn extend(&self, more: Duration) {
        *lock(&self.deadline) += more;
    }

    /// Says how many tests the group had in earlier runs.
    pub(in crate::session::resources) fn usual(&self, tests: usize) {
        lock(&self.state).usual(tests);
    }

    /// Says how many of the group's tests will ask for a copy.
    pub(in crate::session::resources) fn expect(&self, tests: usize) {
        lock(&self.state).left = Some(tests.try_into().unwrap_or(u32::MAX));
        self.changed.notify_all();
    }

    fn wait<'s>(&self, state: MutexGuard<'s, State>) -> MutexGuard<'s, State> {
        let waited = self.changed.wait_timeout(state, Duration::from_millis(200));
        waited.map_or_else(|gone| gone.into_inner().0, |(state, _)| state)
    }

    /// A fresh copy for one test. `inline` does the work itself, when nothing may run beside the
    /// tests. What went wrong for all tests is told to the first of them only.
    pub(in crate::session::resources) fn take(
        &self,
        batch: &Batch<'_>,
        inline: bool,
    ) -> Result<Taken, Option<ResourceFault>> {
        let began = Instant::now();
        let hand = Hand::new(batch, self);
        let mut state = lock(&self.state);
        state.waiting += 1;
        self.changed.notify_all();
        let copy = loop {
            if let Some(ready) = state.ready.pop_front() {
                break Ok(ready.copy);
            }
            if let Some(why) = state.fault.clone() {
                let again = std::mem::replace(&mut state.told, true);
                break Err((!again).then_some(why));
            }
            if batch.grant.cancelled() || Instant::now() >= self.until() {
                let why = "the time of the tests was over before a copy was there";
                break Err(Some(why.into()));
            }
            if inline && let Some(work) = state.next(false, hand.service.several) {
                drop(state);
                hand.work(work);
                state = lock(&self.state);
                continue;
            }
            state = self.wait(state);
        };
        state.waiting -= 1;
        state.left = state.left.map(|left| left.saturating_sub(1));
        state.waited += began.elapsed();
        let open = state.open.clone();
        drop(state);
        self.changed.notify_all();
        let copy = copy?;
        let open = open.ok_or_else(|| Some("a service vanished before its test".into()))?;
        self.placed(batch, hand.service, copy, &open).map_err(Some)
    }

    fn placed(
        &self,
        batch: &Batch<'_>,
        service: &ServiceDef,
        copy: Fresh,
        open: &Open,
    ) -> Result<Taken, ResourceFault> {
        let began = Instant::now();
        let places = open.places.take(self.until(), &|| batch.grant.cancelled());
        lock(&self.state).waited += began.elapsed();
        let given = places.and_then(|places| {
            let places = places.ok_or("no place at the service was free in time")?;
            Ok((places, open.hold.told.exports(service, &copy.written)?))
        });
        match given {
            Ok((places, exports)) => Ok(Taken {
                copy,
                exports,
                _places: places,
            }),
            Err(why) => {
                self.end(copy);
                Err(why.into())
            }
        }
    }

    /// Takes the copy back from a test whose processes have all ended.
    pub(in crate::session::resources) fn back(&self, taken: Taken) {
        self.end(taken.copy);
    }

    fn end(&self, copy: Fresh) {
        lock(&self.state).used.push_back(copy);
        self.changed.notify_all();
    }

    /// Ends every copy that is still there, when no test runs any more.
    fn close(&self) {
        self.over.store(true, Ordering::Release);
        let mut state = lock(&self.state);
        let unused = std::mem::take(&mut state.ready);
        state
            .used
            .extend(unused.into_iter().map(|ready| ready.copy));
        drop(state);
        self.changed.notify_all();
    }

    /// Gives `workers` what the group still holds and what went wrong, and tells how long its
    /// tests waited.
    pub(in crate::session::resources) fn settle(&self, workers: &mut Workers) -> Duration {
        let mut state = lock(&self.state);
        workers.held.append(&mut state.before);
        let open = state.open.take();
        workers
            .held
            .extend(open.map(|open| open.hold.entry.clone()));
        workers.uncertain.fetch_or(state.unsure, Ordering::AcqRel);
        lock(&workers.retirement).startup.append(&mut state.late);
        state.waited
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_one() -> Ready {
        Ready {
            copy: Fresh::default(),
            _stock: None,
        }
    }

    #[test]
    fn no_more_copies_are_begun_than_tests_can_still_take() {
        let state = |left, ready: usize, making, waiting| State {
            left,
            ready: std::iter::repeat_with(ready_one).take(ready).collect(),
            making,
            waiting,
            ahead: 8,
            ..State::default()
        };
        for (state, wanted) in [
            // Nobody knows the number of tests while they are still built.
            (state(None, 0, 0, 0), 8),
            (state(None, 3, 5, 0), 0),
            (state(Some(3), 0, 0, 0), 3),
            (state(Some(3), 1, 1, 0), 1),
            (state(Some(0), 0, 0, 0), 0),
            // A test that runs again was not counted.
            (state(Some(0), 0, 0, 1), 1),
        ] {
            assert_eq!(state.wanted(), wanted);
        }
        // With a full stock, only the tests that wait already get a copy.
        let mut full = state(None, 0, 1, 3);
        full.full = Some(Instant::now());
        assert_eq!((full.wanted(), full.missing()), (2, 2));
    }

    #[test]
    fn copies_made_before_the_tests_are_known_follow_earlier_runs() {
        for (earlier, wanted) in [(0, 40), (2, 2), (300, 40)] {
            let mut state = State {
                ahead: 40,
                ..State::default()
            };
            state.usual(earlier);
            assert_eq!(state.wanted(), wanted);
            // More tests than before wait for no more than their turn.
            state.left = Some(50);
            state.waiting = 5;
            assert_eq!(state.wanted(), wanted.max(5));
        }
    }
}
