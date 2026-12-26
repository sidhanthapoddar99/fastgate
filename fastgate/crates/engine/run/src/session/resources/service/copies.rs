//! A fresh copy of a service for each test of a group. The copies are made ahead of the tests and
//! beside them, from the moment the group starts, so a test seldom waits for one.
mod hands;
use super::{
    Fresh, Hold,
    place::{Places, Stock, StockPlace},
};
use crate::process::clock;
use crate::session::resources::{Batch, ResourceFault, Session, Workers};
use fastgate_base::{fs::flock::FileLock, sync::lock};
use fastgate_resources::Entry;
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
    /// Of those being made, how many rely on a waiting test's service place.
    direct: u32,
    /// A test that stopped waiting can still have a copy on the way.
    cancelled: Vec<FileLock>,
    /// Until when no copy is made ahead, because the service has enough of them.
    full: Option<Instant>,
    /// The tests that wait for a copy now.
    waiting: u32,
    /// The tests that will still ask, when somebody said how many there are.
    left: Option<u32>,
    ahead: u32,
    used: VecDeque<Ready>,
    /// Why there are no more copies, and whether a test told it already.
    fault: Option<ResourceFault>,
    told: bool,
    /// What went wrong when copies ended.
    late: Vec<ResourceFault>,
    waited: Duration,
}

/// A copy on the shelf or being ended. Only a test's own place can stand in for a stock lock.
struct Ready {
    copy: Fresh,
    stock: Option<StockPlace>,
}

/// The running service, as the group's hands use it.
struct Open {
    /// Holds the service for the group, with the files of its copies.
    hold: Hold,
    places: Places,
    /// The copies that may wait for a test or cleanup, over all groups and runs.
    stock: Arc<Stock>,
}

/// A copy in the hands of one test, with its place at the service.
pub(in crate::session::resources) struct Taken {
    copy: Fresh,
    pub(in crate::session::resources) exports: super::Env,
    stock: Arc<Stock>,
    _places: Vec<FileLock>,
}

enum Work {
    Open,
    /// So many copies, of which some are for tests that wait already.
    Make(u32, u32),
    End(Ready),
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
        self.direct += missing;
        Some(Work::Make(count, missing))
    }

    /// Serve copies that already have a test place before taking any from stock.
    fn made(&mut self, made: Vec<Fresh>, mut stock: Vec<StockPlace>, missing: u32) {
        for (index, copy) in made.into_iter().enumerate() {
            if index < missing as usize {
                self.ready.push_front(Ready { copy, stock: None });
            } else {
                self.ready.push_back(Ready {
                    copy,
                    stock: stock.pop(),
                });
            }
        }
    }

    /// A later batch made ahead can finish first. Leave enough tests waiting
    /// to cover the copies already being made on their service places.
    fn take(&mut self) -> Option<Fresh> {
        if self.ready.front()?.stock.is_some() && self.waiting <= self.direct {
            return None;
        }
        self.ready.pop_front().map(|ready| ready.copy)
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
        if over {
            return self.ready.pop_front().map(Work::End);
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
        let open = self.wait_for(&hand, inline, |state| state.open.clone()).1?;
        // Only a test holding a place can ask for a copy outside the stock.
        let places = open
            .places
            .take(self.until(), &|| batch.grant.cancelled())
            .map_err(|why| Some(why.into()))?
            .ok_or_else(|| Some("no place at the service was free in time".into()))?;
        let (copy, places) = self.copy(&hand, inline, places, began)?;
        let mut taken = Taken {
            copy,
            exports: Default::default(),
            stock: open.stock.clone(),
            _places: places,
        };
        match open.hold.told.exports(hand.service, &taken.copy.written) {
            Ok(exports) => {
                taken.exports = exports;
                Ok(taken)
            }
            Err(why) => {
                self.back(batch, taken);
                Err(Some(why.into()))
            }
        }
    }

    fn copy(
        &self,
        hand: &Hand<'_>,
        inline: bool,
        places: Vec<FileLock>,
        began: Instant,
    ) -> Result<(Fresh, Vec<FileLock>), Option<ResourceFault>> {
        lock(&self.state).waiting += 1;
        self.changed.notify_all();
        let (mut state, copy) = self.wait_for(hand, inline, State::take);
        state.waiting -= 1;
        state.left = state.left.map(|left| left.saturating_sub(1));
        state.waited += began.elapsed();
        let result = match copy {
            Ok(copy) => Ok((copy, places)),
            Err(why) => {
                if state.waiting < state.direct {
                    state.cancelled.extend(places);
                }
                Err(why)
            }
        };
        drop(state);
        self.changed.notify_all();
        result
    }

    fn wait_for<T>(
        &self,
        hand: &Hand<'_>,
        inline: bool,
        ready: impl Fn(&mut State) -> Option<T>,
    ) -> (MutexGuard<'_, State>, Result<T, Option<ResourceFault>>) {
        let mut state = lock(&self.state);
        loop {
            if let Some(value) = ready(&mut state) {
                return (state, Ok(value));
            }
            if let Some(why) = state.fault.clone() {
                let again = std::mem::replace(&mut state.told, true);
                return (state, Err((!again).then_some(why)));
            }
            if hand.batch.grant.cancelled() || Instant::now() >= self.until() {
                let why = "the time of the tests was over before a copy was there";
                return (state, Err(Some(why.into())));
            }
            if inline && let Some(work) = state.next(false, hand.service.several) {
                drop(state);
                hand.work(work);
                state = lock(&self.state);
                continue;
            }
            state = self.wait(state);
        }
    }

    /// Takes the copy back from a test whose processes have all ended.
    pub(in crate::session::resources) fn back(&self, batch: &Batch<'_>, taken: Taken) {
        self.end(taken, |work| Hand::new(batch, self).work(work));
    }

    /// Keep the test's place through cleanup if no stock place can take it over.
    fn end(&self, taken: Taken, inline: impl FnOnce(Work)) {
        let copy = taken.copy;
        match taken.stock.one_now() {
            Ok(Some(place)) => {
                let ready = Ready {
                    copy,
                    stock: Some(place),
                };
                lock(&self.state).used.push_back(ready);
                self.changed.notify_all();
                return;
            }
            Err(why) => lock(&self.state).late.push(why.into()),
            Ok(None) => {}
        }
        inline(Work::End(Ready { copy, stock: None }));
    }

    /// Hands also end copies that were still being made when the group closed.
    fn close(&self) {
        let _state = lock(&self.state);
        self.over.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    /// Gives `workers` what the group still holds and what went wrong, and tells how long its
    /// tests waited.
    pub(in crate::session::resources) fn settle(&self, workers: &mut Workers) -> Duration {
        let mut state = lock(&self.state);
        state.cancelled.clear();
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
    use fastgate_workspace::config::keys::service::ServiceDef;

    #[test]
    fn slow_ends_never_leave_more_copies_than_the_service_and_its_stock_hold() {
        let folder = tempfile::tempdir().unwrap();
        let service = ServiceDef {
            at_once: std::num::NonZeroU32::new(1),
            ..ServiceDef::default()
        };
        let places = Places::new(folder.path(), &service, "tests").unwrap();
        let stock = Places::stock(folder.path(), &service).unwrap();
        let peer = Places::stock(folder.path(), &service).unwrap();
        let shelf = Shelf::new("db", 1, Instant::now(), Arc::new(Session::new().unwrap()));
        // No hand finishes a cleanup while the tests run. A second group makes
        // as many copies ahead as the stock still allows.
        for test in 0..8 {
            let taken = Taken {
                copy: Fresh::default(),
                exports: Default::default(),
                stock: stock.clone(),
                _places: places.take(Instant::now(), &|| true).unwrap().unwrap(),
            };
            let other = peer.free_now(1).unwrap();
            let live = 1 + lock(&shelf.state).used.len() + other.len();
            assert!(
                live <= 2,
                "{live} copies for one test place and one in stock"
            );
            drop(other);
            shelf.end(taken, |_| {
                assert_ne!(test, 0, "the first cleanup has room in stock");
                assert!(places.take(Instant::now(), &|| true).unwrap().is_none());
            });
        }
        let ending = lock(&shelf.state).used.pop_front().expect("queued cleanup");
        assert!(peer.one_now().unwrap().is_none(), "still being cleaned");
        drop(ending);
        assert!(peer.one_now().unwrap().is_some(), "cleanup finished");
    }

    #[test]
    fn a_batch_that_finishes_first_cannot_spend_a_waiting_tests_place_twice() {
        let folder = tempfile::tempdir().unwrap();
        let stock = Places::stock(folder.path(), &ServiceDef::default()).unwrap();
        let mut state = State {
            waiting: 1,
            ..State::default()
        };
        assert!(matches!(state.make(1), Some(Work::Make(1, 1))));
        // Another hand finished making a spare while the first was still busy.
        state.ready.push_back(Ready {
            copy: Fresh::default(),
            stock: Some(stock.one_now().unwrap().unwrap()),
        });
        assert!(
            state.take().is_none(),
            "the first copy still needs its place"
        );
        state.waiting += 1;
        assert!(state.take().is_some(), "a second test can take the spare");
    }

    fn ready_one() -> Ready {
        Ready {
            copy: Fresh::default(),
            stock: None,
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
