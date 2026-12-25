//! The threads that make copies for a shelf and end the used ones, beside the tests.
use super::{Fresh, Open, Ready, Shelf, Work};
use crate::session::resources::{
    Batch, Claimed, ResourceFault, Workers, fault,
    service::{self, place::Places},
    warm,
    worker::Worker,
};
use fastgate_base::sync::lock;
use fastgate_workspace::config::keys::{resource::ResourceDef, service::ServiceDef};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

/// The most threads that make and end the copies of one group.
const HANDS: u32 = 6;

/// One of the threads that work for a shelf.
pub(super) struct Hand<'a> {
    batch: &'a Batch<'a>,
    shelf: &'a Shelf,
    spec: &'a ResourceDef,
    pub(super) service: &'a ServiceDef,
}

impl<'a> Hand<'a> {
    pub(super) fn new(batch: &'a Batch<'a>, shelf: &'a Shelf) -> Self {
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
                state
                    .used
                    .extend(unused.into_iter().map(|ready| ready.copy));
                continue;
            }
            state = shelf.wait(state);
        }
    }

    pub(super) fn work(&self, work: Work) {
        let mut own = Workers::with_capture(self.shelf.capture.clone(), self.shelf.until());
        let result = match work {
            Work::Open => {
                let _span = fastgate_base::trace::span("service");
                let opened = self.open(&mut own);
                lock(&self.shelf.state).opening = false;
                opened.map(|open| lock(&self.shelf.state).open = Some(Arc::new(open)))
            }
            Work::Make(count, missing) => {
                let made = self.stocked(count, missing, &mut own);
                lock(&self.shelf.state).making -= count;
                made
            }
            Work::End(copy) => {
                let _span = fastgate_base::trace::span("service_copy_end");
                let ended = self.end(&copy, &mut own);
                if let Some(why) = ended.unwrap_or_else(Some) {
                    // Every copy of a killed service tells of the same kill.
                    let why = own.protect(why);
                    fault::add_kills(&mut lock(&self.shelf.state).late, vec![why]);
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
        let until = own.until;
        let locked = warm::acquire(
            loaded,
            grant,
            name,
            until,
            Some(&self.shelf.over),
            warm::Scope {
                parent: self.batch.slice,
                cases: None,
                borrower: own,
            },
        )?;
        // What the service waited for before it started is not the tests' time.
        self.shelf
            .extend(own.until.saturating_duration_since(until));
        let locked = locked.ok_or("a program in the background has no copy for each test")?;
        let hold = service::hold(loaded, grant, name, &locked, &self.shelf.capture)?;
        let places = Places::new(&hold.folder, self.service, self.batch.target)?;
        let stock = Places::stock(&hold.folder, self.service)?;
        lock(&self.shelf.state).before.append(&mut own.held);
        Ok(Open {
            hold,
            places,
            stock,
        })
    }

    fn opened(&self) -> Result<Arc<Open>, ResourceFault> {
        let open = lock(&self.shelf.state).open.clone();
        Ok(open.ok_or("a service vanished before its copies")?)
    }

    /// Makes the copies for the `missing` tests that wait already, and of the others of `count` as
    /// many as the service's stock still takes.
    fn stocked(&self, count: u32, missing: u32, own: &mut Workers) -> Result<(), ResourceFault> {
        let ahead = count - missing;
        let mut stock = self.opened()?.stock.free_now(ahead)?;
        let taken = u32::try_from(stock.len()).unwrap_or(ahead);
        if taken < ahead {
            lock(&self.shelf.state).full = Some(Instant::now() + super::FULL);
        }
        if missing + taken == 0 {
            return Ok(());
        }
        let _span = fastgate_base::trace::span("service_copy");
        let made = self.make(missing + taken, own)?;
        let waited_for = made.len().saturating_sub(stock.len());
        let ready = made.into_iter().enumerate().map(|(index, copy)| {
            let _stock = (index >= waited_for).then(|| stock.pop()).flatten();
            Ready { copy, _stock }
        });
        lock(&self.shelf.state).ready.extend(ready);
        Ok(())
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

    fn end(&self, copy: &Fresh, own: &mut Workers) -> Result<Option<ResourceFault>, ResourceFault> {
        let open = self.opened()?;
        let check = self.batch.grant.stop_check()?;
        let mut worker = self.worker(own, &open.hold.dir);
        // A test that took all the time there was leaves its copy behind like any other.
        worker.until = worker.until.max(Instant::now() + super::ENDING);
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
            until: self.shelf.until(),
            server_until: self.shelf.until(),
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
