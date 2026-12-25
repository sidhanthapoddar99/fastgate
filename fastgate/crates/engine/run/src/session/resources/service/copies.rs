//! A fresh copy of a service for each test of a group. The copies are made ahead of the tests and
//! beside them, from the moment the group starts, so a test seldom waits for one.
mod hands;
use super::{Fresh, Hold, place::Places};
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

/// How many times as many copies as tests can run at once are made ahead, at most.
const AHEAD: u32 = 4;

/// The copies of one service that a group of tests takes, one for each test.
pub(in crate::session::resources) struct Shelf {
    pub(in crate::session::resources) name: String,
    /// How many of the group's tests can start at once.
    width: u32,
    until: Instant,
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
    ready: VecDeque<Fresh>,
    making: u32,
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

/// The running service, as the group's hands use it.
struct Open {
    /// Holds the service for the group, with the files of its copies.
    hold: Hold,
    places: Places,
}

/// A copy in the hands of one test, with its place at the service.
pub(in crate::session::resources) struct Taken {
    copy: Fresh,
    pub(in crate::session::resources) exports: super::Env,
    _places: Vec<FileLock>,
}

enum Work {
    Open,
    Make(u32),
    End(Fresh),
}

impl State {
    /// How many copies to begin now.
    fn wanted(&self) -> u32 {
        let left = self.left.map_or(self.ahead, |left| left.min(self.ahead));
        let there = u32::try_from(self.ready.len()).unwrap_or(u32::MAX);
        left.max(self.waiting)
            .saturating_sub(there.saturating_add(self.making))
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
        let wanted = match over || self.fault.is_some() {
            true => 0,
            false => self.wanted(),
        };
        let first = self.making == 0 || self.waiting > self.making;
        if wanted > 0 && first {
            let count = if several { wanted } else { 1 };
            self.making += count;
            return Some(Work::Make(count));
        }
        if let Some(copy) = self.used.pop_front() {
            return Some(Work::End(copy));
        }
        if wanted > 0 && !several {
            self.making += 1;
            return Some(Work::Make(1));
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
            until,
            capture,
            state: Mutex::new(state),
            changed: Condvar::new(),
            over: AtomicBool::new(false),
        }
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
        if state.ready.is_empty() && state.open.is_some() {
            let most = self.width.saturating_mul(AHEAD);
            state.ahead = state.ahead.saturating_mul(2).min(most);
        }
        self.changed.notify_all();
        let copy = loop {
            if let Some(copy) = state.ready.pop_front() {
                break Ok(copy);
            }
            if let Some(why) = state.fault.clone() {
                let again = std::mem::replace(&mut state.told, true);
                break Err((!again).then_some(why));
            }
            if batch.grant.cancelled() || Instant::now() >= self.until {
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
        let places = open.places.take(self.until, &|| batch.grant.cancelled());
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
        state.used.extend(unused);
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

    #[test]
    fn no_more_copies_are_begun_than_tests_can_still_take() {
        let state = |left, ready: usize, making, waiting| State {
            left,
            ready: vec![Fresh::default(); ready].into(),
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
    }
}
