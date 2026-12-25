//! The recipes that the run's leaves need. A leaf starts as soon as those that it waits for have
//! ended, and one that waits for none starts at once: the key of a target holds what they made, so
//! nobody looks for its pass before.

mod awaited;

use super::{
    AtomicBool, Batch, Driver, Failure, Ordering, WorkerEvent, fault, mpsc, output_fault, services,
    thread,
};
use crate::commands::recipes::{Due, Kitchen, shown};
use crate::frame::events::seen::Seen;
pub(super) use awaited::Awaited;
use awaited::parts;
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_queue::run_table::Suite;
use fastgate_run::recipes::Told;
use fastgate_run::session::{StepReport, run_redactor};
use fastgate_workspace::config::JobId;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// How the recipes ended that ran beside the leaves.
pub(super) type Cooked = Result<Vec<StepReport>, Failure>;

impl Driver<'_, '_> {
    /// The recipes that must run beside the leaves that wait for none of them. When no leaf could
    /// start meanwhile, they run here. A leaf whose pass the run's starter found needs none.
    pub(super) fn begin_recipes(
        &self,
        batch: &mut Batch,
        dir: &Folder,
    ) -> Result<Option<Due>, Failure> {
        let work = self.work;
        let answered = |name: &str| work.answered.is_some_and(|a| a.passes.contains_key(name));
        let left = batch.graph.nodes();
        let left: Vec<&JobId> = left.filter(|id| !answered(id.run_name())).collect();
        let names = || left.iter().map(|id| id.run_name());
        let stopped = || self.interrupt.requested();
        let due = self.kitchen((dir, self.width), &stopped, |kitchen| kitchen.look(names()))?;
        if due.is_empty() {
            return Ok(None);
        }
        if self.parallel && self.width > 1 {
            let mut waits = due.awaited(work.loaded, names());
            if waits.len() < left.len() {
                let open = left.iter().filter_map(|id| {
                    let recipes = waits.remove(id.run_name())?;
                    Some(((*id).clone(), recipes))
                });
                let open: BTreeMap<_, _> = open.collect();
                batch.recipes = Awaited {
                    all: open.keys().cloned().collect(),
                    left: due.count(),
                    open,
                    ..Awaited::default()
                };
                return Ok(Some(due));
            }
        }
        let ran = self.kitchen((dir, self.width), &stopped, |kitchen| {
            kitchen.cook(due, &|name, told| self.show(name, told))
        })?;
        add(batch, &ran);
        Ok(None)
    }

    /// Starts the recipes on a thread of their own. They hold half of the run's threads, rounded
    /// down, because a suite starts on no less than half beside work whose end nobody knows. Each
    /// recipe may use as many as that, and its part of them goes back as soon as it has ended.
    pub(super) fn cook_beside<'scope, 'env>(
        &'env self,
        scope: &'scope thread::Scope<'scope, 'env>,
        batch: &mut Batch,
        (due, dir): (Due, &'env Folder),
        (send, abort): (mpsc::Sender<WorkerEvent>, &'env AtomicBool),
    ) -> Result<(), Failure> {
        let (run, width) = (RunId::generate(), batch.width / 2);
        Self::fund_recipes(batch, &run, width)?;
        let cook = move || {
            let stopped = || self.stop_for(&run) || abort.load(Ordering::Acquire);
            let tells = |name: &str, told| {
                self.show(name, told);
                if told != Told::Starts {
                    let _ = send.send(WorkerEvent::Made(name.to_owned()));
                }
            };
            let cook = || {
                panic_for_test();
                self.kitchen((dir, width), &stopped, |kitchen| kitchen.cook(due, &tells))
            };
            let ended = catch_unwind(AssertUnwindSafe(cook));
            let ended = ended.unwrap_or_else(|_| Err(fault("the recipes' supervisor panicked")));
            let _ = send.send(WorkerEvent::Cooked(Box::new(ended)));
        };
        let started = thread::Builder::new().spawn_scoped(scope, cook);
        started.map(drop).map_err(output_fault)
    }

    /// Takes the threads of the recipes of `run`, in [`parts`]. They start before every target, so
    /// the threads are free.
    fn fund_recipes(batch: &mut Batch, run: &RunId, width: u32) -> Result<(), Failure> {
        for (at, slots) in parts(width, batch.recipes.left).enumerate() {
            let name = format!("{run}.{at}");
            let part = Suite {
                place: 0,
                slots,
                processes: 0,
                each: 0,
                passes: false,
            };
            let begun = batch.suites.begin(&name, part).map_err(fault)?;
            begun.map_err(|_| fault("the shared recipes found the run's threads in use"))?;
            batch.recipes.parts.push(name);
        }
        Ok(())
    }

    /// A recipe ended or stays as it is, so its part of the threads goes back. Behind one that
    /// failed, a leaf's own worker says so.
    pub(super) fn recipe_ended(batch: &mut Batch, recipe: &str) -> Result<(), Failure> {
        match batch.recipes.ended(recipe) {
            Some(part) => batch.suites.end(&part, None).map_err(fault),
            None => Ok(()),
        }
    }

    /// All recipes have ended, so the rest of their threads is free. An error leaves these held,
    /// because a process of a recipe may live on.
    pub(super) fn recipes_ended(batch: &mut Batch, ended: Cooked) -> Result<(), Failure> {
        let parts = std::mem::take(&mut batch.recipes.parts);
        add(batch, &ended?);
        for part in parts {
            batch.suites.end(&part, None).map_err(fault)?;
        }
        batch.recipes.all_ended();
        Ok(())
    }

    /// Looks for a pass of each leaf whose recipes have just ended. One without a pass may start.
    pub(super) fn settle_free(&self, batch: &mut Batch, dir: &Folder) -> Result<(), Failure> {
        if !batch.recipes.looks_later() {
            return Ok(());
        }
        self.look_for_passes(batch, dir)?;
        for id in std::mem::take(&mut batch.recipes.free) {
            // No worker of it comes to give its services back.
            if batch.results.contains_key(&id) && batch.services.includes(&id) {
                let given = batch.services.release(&self.service_grant(), &id, true);
                given.map_err(services::service_fault)?;
            }
        }
        batch.release_held()
    }

    fn kitchen<T>(
        &self,
        (dir, threads): (&Folder, u32),
        stopped: &(dyn Fn() -> bool + Sync),
        work: impl FnOnce(&Kitchen<'_>) -> T,
    ) -> T {
        let reused = |args| crate::selection::reuses_nothing(args, &self.work.loaded.config);
        work(&Kitchen {
            loaded: self.work.loaded,
            home: self.home,
            project: self.work.project,
            lease: self.lease,
            dir: Some(dir),
            redactor: &run_redactor(&self.work.loaded.config, self.work.filter),
            fresh: self.work.args.is_some_and(reused),
            stopped,
            threads,
        })
    }

    fn show(&self, name: &str, told: Told) {
        if let Some(passed) = shown(told) {
            let name = name.to_owned();
            self.publish(None, Seen::Step { name, passed });
        }
    }
}

/// Panics in a test build's run that asks for it, so a test can prove that a panic in the recipes'
/// supervisor still ends the run.
fn panic_for_test() {
    if std::env::var_os("FG_TEST_RUNTIME").is_some()
        && std::env::var_os("FG_TEST_PANIC_IN_RECIPES").is_some()
    {
        panic!("the test asked the recipes' supervisor to panic");
    }
}

fn add(batch: &mut Batch, ran: &[StepReport]) {
    let reports = ran.iter().map(crate::runview::output::step);
    batch.steps.extend(reports);
}
