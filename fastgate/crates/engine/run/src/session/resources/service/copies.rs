//! A fresh copy of a service for each test of a group. The copies are made ahead of the tests and
//! beside them, from the moment the group starts, so a test seldom waits for one.
use super::{self as service, Fresh, Hold, place::Places};
use crate::session::resources::{
    Batch, Claimed, ResourceFault, Session, Workers, warm, worker::Worker,
};
use fastgate_base::{fs::flock::FileLock, sync::lock};
use fastgate_resources::Entry;
use fastgate_workspace::config::keys::{resource::ResourceDef, service::ServiceDef};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// The most threads that make and end the copies of one group.
const HANDS: u32 = 6;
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
    fault: Option<ResourceFault>,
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
    /// tests.
    pub(in crate::session::resources) fn take(
        &self,
        batch: &Batch<'_>,
        inline: bool,
    ) -> Result<Taken, ResourceFault> {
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
            if let Some(why) = &state.fault {
                break Err(why.clone());
            }
            if batch.grant.cancelled() || Instant::now() >= self.until {
                break Err("the time of the tests was over before a copy was there".into());
            }
            if inline {
                if let Some(work) = state.next(false, hand.service.several) {
                    drop(state);
                    hand.work(work);
                    state = lock(&self.state);
                    continue;
                }
            }
            state = self.wait(state);
        };
        state.waiting -= 1;
        state.left = state.left.map(|left| left.saturating_sub(1));
        state.waited += began.elapsed();
        let open = state.open.clone();
        drop(state);
        self.changed.notify_all();
        let (copy, open) = (copy?, open.ok_or("a service vanished before its test")?);
        self.placed(batch, hand.service, copy, &open)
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

/// One of the threads that work for a shelf.
struct Hand<'a> {
    batch: &'a Batch<'a>,
    shelf: &'a Shelf,
    spec: &'a ResourceDef,
    service: &'a ServiceDef,
}

impl<'a> Hand<'a> {
    fn new(batch: &'a Batch<'a>, shelf: &'a Shelf) -> Self {
        let spec = &batch.loaded.project.resource[&shelf.name].value;
        let service = spec.service.as_ref().expect("a shelf belongs to a service");
        Self {
            batch,
            shelf,
            spec,
            service,
        }
    }

    fn run(&self) {
        let shelf = self.shelf;
        let mut state = lock(&shelf.state);
        loop {
            let over = shelf.over.load(Ordering::Acquire);
            if let Some(work) = state.next(over, self.service.several) {
                drop(state);
                self.work(work);
                state = lock(&shelf.state);
                continue;
            }
            if over && state.done() {
                return;
            }
            if over && !state.ready.is_empty() {
                let unused = std::mem::take(&mut state.ready);
                state.used.extend(unused);
                continue;
            }
            state = shelf.wait(state);
        }
    }

    fn work(&self, work: Work) {
        let mut own = Workers::with_capture(self.shelf.capture.clone(), self.shelf.until);
        let result = match work {
            Work::Open => {
                let _span = fastgate_base::trace::span("service");
                let opened = self.open(&mut own);
                lock(&self.shelf.state).opening = false;
                opened.map(|open| lock(&self.shelf.state).open = Some(Arc::new(open)))
            }
            Work::Make(count) => {
                let _span = fastgate_base::trace::span("service_copy");
                let made = self.make(count, &mut own);
                let mut state = lock(&self.shelf.state);
                state.making -= count;
                made.map(|made| state.ready.extend(made))
            }
            Work::End(copy) => {
                let _span = fastgate_base::trace::span("service_copy_end");
                if let Err(why) = self.end(&copy, &mut own) {
                    let why = own.protect(why);
                    lock(&self.shelf.state).late.push(why);
                }
                Ok(())
            }
        };
        let mut state = lock(&self.shelf.state);
        state.unsure |= own.uncertain.load(Ordering::Acquire);
        if let Err(why) = result {
            state.fault.get_or_insert(own.protect(why));
        }
        drop(state);
        self.shelf.changed.notify_all();
    }

    fn open(&self, own: &mut Workers) -> Result<Open, ResourceFault> {
        let (loaded, grant) = (self.batch.loaded, self.batch.grant);
        let name = &self.shelf.name;
        let locked = warm::acquire(
            loaded,
            grant,
            name,
            None,
            self.shelf.until,
            Some(&self.shelf.over),
            warm::Scope {
                parent: self.batch.slice,
                cases: None,
                borrower: own,
            },
        )?;
        let locked = locked.ok_or("a program in the background has no copy for each test")?;
        let hold = service::hold(loaded, grant, name, &locked, &self.shelf.capture)?;
        let places = Places::new(&hold.folder, self.service, self.batch.target)?;
        lock(&self.shelf.state).before.append(&mut own.held);
        Ok(Open { hold, places })
    }

    fn opened(&self) -> Result<Arc<Open>, ResourceFault> {
        let open = lock(&self.shelf.state).open.clone();
        Ok(open.ok_or("a service vanished before its copies")?)
    }

    fn make(&self, count: u32, own: &mut Workers) -> Result<Vec<Fresh>, ResourceFault> {
        let open = self.opened()?;
        let calm = lock(&self.shelf.state).waiting == 0;
        own.held.push(open.hold.entry.clone());
        let mut worker = self.worker(own, &open.hold.dir);
        let check = self
            .batch
            .check
            .as_ref()
            .ok_or("no leave to start a service's command")?;
        let made = worker.fresh(
            self.spec,
            self.service,
            &open.hold.told,
            (count, calm),
            check,
        )?;
        // A name that no command set is the same for every copy, so it is told before a test runs.
        for copy in &made {
            open.hold.told.exports(self.service, &copy.written)?;
        }
        Ok(made)
    }

    fn end(&self, copy: &Fresh, own: &mut Workers) -> Result<(), ResourceFault> {
        let open = self.opened()?;
        let check = self.batch.grant.stop_check()?;
        let mut worker = self.worker(own, &open.hold.dir);
        worker
            .end(self.spec, &open.hold.told, copy, &check)
            .map_err(|why| {
                why.within(|why| format!("a copy of `{}` did not end: {why}", self.service.name))
            })
    }

    fn worker<'w>(&'w self, own: &'w mut Workers, dir: &'w Claimed) -> Worker<'w> {
        Worker {
            name: &self.service.name,
            root: &self.batch.loaded.root,
            file: self.batch.loaded.resource_path(&self.shelf.name),
            dir,
            grant: self.batch.grant,
            capture: &own.capture,
            held: &mut own.held,
            published: &own.published,
            uncertain: &own.uncertain,
            servers: &mut own.servers,
            until: self.shelf.until,
            server_until: self.shelf.until,
            cancelled: None,
        }
    }
}

/// Runs `tests` while hands make copies for them and end the used ones.
pub(in crate::session) fn beside<R>(
    batch: &Batch<'_>,
    shelves: &[Arc<Shelf>],
    tests: impl FnOnce() -> R,
) -> R {
    std::thread::scope(|scope| {
        for shelf in shelves {
            let hands = if shelf.capture.can_overlap() {
                shelf.width.div_ceil(2).clamp(2, HANDS)
            } else {
                0
            };
            for _ in 0..hands {
                scope.spawn(|| Hand::new(batch, shelf).run());
            }
        }
        let result = tests();
        for shelf in shelves {
            shelf.close();
            if !shelf.capture.can_overlap() {
                Hand::new(batch, shelf).run();
            }
        }
        result
    })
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
