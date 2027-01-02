//! The recipes that the run's leaves need. A leaf starts as soon as those that it waits for have
//! ended, and one that waits for none starts at once: the key of a target holds what they made, so
//! nobody looks for its pass before.

mod awaited;

use super::{
    AtomicBool, Batch, Driver, Failure, Ordering, WorkerEvent, fault, mpsc, output_fault, services,
    thread,
};
use crate::commands::recipes::{Due, Kitchen, shown, unkept};
use crate::frame::events::seen::Seen;
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_queue::run_table::Suite;
use fastgate_run::recipes::Told;
use fastgate_run::session::{StepReport, run_redactor};
use fastgate_workspace::config::{JobId, Loaded, Recipes, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The recipes that the leaves without a result wait for. Two of these leaves may run at one time, and
/// one then opens what its recipes made beside the other.
pub(super) fn beside(recipes: &Recipes, batch: &Batch) -> BTreeSet<String> {
    if recipes.blocks.is_empty() {
        return BTreeSet::new();
    }
    let left = batch.places.keys();
    let left = left.filter(|id| !batch.results.contains_key(*id));
    let needed = recipes.needed(left.map(JobId::run_name));
    needed.into_iter().map(str::to_owned).collect()
}

/// The leaves that wait for recipes which run beside the others.
#[derive(Default)]
pub(super) struct Awaited {
    inner: awaited::Awaited,
    /// Leaves whose recipes ended and that have not yet competed in a launch wave.
    fresh_after_recipe: BTreeSet<JobId>,
}

impl Awaited {
    /// Whether recipes run beside the leaves now.
    pub(super) fn cooking(&self) -> bool {
        self.inner.cooking()
    }

    /// Whether the leaf may not start yet.
    pub(super) fn holds(&self, id: &JobId) -> bool {
        self.inner.holds(id)
    }

    /// Whether recipes ran for any leaf (beside or synchronously).
    pub(super) fn any(&self) -> bool {
        self.inner.any()
    }

    /// Those of `ready` whose recipes just ended, clearing every leaf that is no longer held so
    /// later waves record width/serial waits rather than step waits.
    pub(super) fn take_waiting<'a>(
        &mut self,
        ready: impl IntoIterator<Item = &'a JobId>,
    ) -> BTreeSet<JobId> {
        let mut waiting = BTreeSet::new();
        for id in ready {
            if self.fresh_after_recipe.contains(id) {
                waiting.insert(id.clone());
            }
        }
        self.fresh_after_recipe
            .retain(|id| self.inner.open.contains_key(id) || self.inner.free.contains(id));
        waiting
    }

    /// Whether the look for passes that comes now is for the leaf: the first one takes all that wait
    /// for nothing, and a later one those that have just become free.
    pub(super) fn looks_at(&self, id: &JobId) -> bool {
        self.inner.looks_at(id)
    }

    /// Whether the look for passes that comes now is not the run's first.
    pub(super) fn looks_later(&self) -> bool {
        self.inner.looks_later()
    }

    pub(super) fn ended(&mut self, recipe: &str) {
        let before = self.inner.free.clone();
        self.inner.ended(recipe);
        for id in self.inner.free.difference(&before) {
            self.fresh_after_recipe.insert(id.clone());
        }
    }

    fn all_ended(&mut self) {
        self.fresh_after_recipe
            .extend(self.inner.open.keys().cloned());
        self.inner.all_ended();
    }

    #[cfg(test)]
    pub(super) fn beside() -> Self {
        Self {
            inner: awaited::Awaited::beside(),
            fresh_after_recipe: BTreeSet::new(),
        }
    }
}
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
        let left: Vec<&JobId> = left
            .filter(|id| {
                !answered(id.run_name())
                    && fastgate_run::session::resource_order::selected(work.loaded, id, work.filter)
            })
            .collect();
        let names = || left.iter().map(|id| id.run_name());
        let stopped = || self.interrupt.requested();
        let due = self.kitchen((dir, self.width), &stopped, |kitchen| kitchen.look(names()))?;
        if due.is_empty() {
            return Ok(None);
        }
        let mut waits = due.awaited(work.loaded, names());
        propagate_group_waits(work.loaded, work.selection, &mut waits);
        if self.parallel && self.width > 1 && waits.len() < left.len() {
            let open = left.iter().filter_map(|id| {
                let recipes = waits.remove(id.run_name())?;
                Some(((*id).clone(), recipes))
            });
            let open: BTreeMap<_, _> = open.collect();
            batch.recipes = Awaited {
                inner: awaited::Awaited {
                    all: open.keys().cloned().collect(),
                    left: due.count(),
                    open,
                    ..awaited::Awaited::default()
                },
                fresh_after_recipe: BTreeSet::new(),
            };
            return Ok(Some(due));
        }
        let waited: Vec<JobId> = left
            .iter()
            .filter(|id| waits.contains_key(id.run_name()))
            .map(|id| (*id).clone())
            .collect();
        let ran = self.kitchen((dir, self.width), &stopped, |kitchen| {
            kitchen.cook(due, &|name, told| self.show(name, told), None)
        })?;
        add(batch, &ran);
        if !ran.is_empty() {
            for id in waited {
                batch.recipes.inner.all.insert(id.clone());
                batch.recipes.fresh_after_recipe.insert(id);
            }
        }
        Ok(None)
    }

    /// Leave enough threads for a parallel suite to start. Only ready blocks ask for their
    /// measured width. Later waves resize the same row as their dependencies finish.
    pub(super) fn cook_beside<'scope, 'env>(
        &'env self,
        scope: &'scope thread::Scope<'scope, 'env>,
        batch: &mut Batch,
        (due, dir): (Due, &'env Folder),
        (send, abort): (mpsc::Sender<WorkerEvent>, &'env AtomicBool),
    ) -> Result<(), Failure> {
        let run = RunId::generate();
        let width = batch.width / 2;
        let slots = due.initial(self.work.loaded, width);
        let table = batch
            .suites
            .table()
            .ok_or_else(|| fault("the run table is missing"))?;
        Self::fund_recipes(batch, &run, slots)?;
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
                // The first request was paid before the checks started. Ask again after
                // a change, or when there was room for only part of the last request.
                let held = std::cell::Cell::new(Some(slots as usize));
                let share = |wanted: usize| {
                    if held.get() == Some(wanted) {
                        return Ok(wanted);
                    }
                    let got = table.processes(run.as_str(), (wanted as u32, 0))? as usize;
                    held.set((got == wanted).then_some(got));
                    Ok(got)
                };
                self.kitchen((dir, width), &stopped, |kitchen| {
                    kitchen.cook(due, &tells, Some(&share))
                })
            };
            let ended = catch_unwind(AssertUnwindSafe(cook));
            let ended = ended.unwrap_or_else(|_| Err(fault("the recipes' supervisor panicked")));
            let _ = send.send(WorkerEvent::Cooked(Box::new(ended)));
        };
        let started = thread::Builder::new().spawn_scoped(scope, cook);
        started.map(drop).map_err(output_fault)
    }

    /// Register the ready commands before any suite can take their slots.
    fn fund_recipes(batch: &mut Batch, run: &RunId, slots: u32) -> Result<(), Failure> {
        let suite = Suite {
            place: 0,
            slots,
            processes: 0,
            each: 0,
            passes: false,
        };
        let begun = batch.suites.begin(run.as_str(), suite).map_err(fault)?;
        begun.map_err(|_| fault("the shared recipes found the run's threads in use"))?;
        batch.recipes.inner.run = Some(run.to_string());
        Ok(())
    }

    /// A fault leaves the row held because a command may live on.
    pub(super) fn recipes_ended(batch: &mut Batch, ended: Cooked) -> Result<(), Failure> {
        add(batch, &ended?);
        if let Some(run) = batch.recipes.inner.run.take() {
            batch.suites.end(&run, None).map_err(fault)?;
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
        for id in std::mem::take(&mut batch.recipes.inner.free) {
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
            retryable: self
                .ctx
                .run_worker
                .as_ref()
                .is_some_and(|p| p.retryable() && !p.of_gate()),
            loaded: self.work.loaded,
            home: self.home,
            project: self.work.project,
            lease: self.lease,
            dir: Some(dir),
            redactor: &run_redactor(&self.work.loaded.config, self.work.filter),
            fresh: self.work.audit || self.work.args.is_some_and(reused),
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

/// Members of one Rust build group compile together, so when any member waits for a due recipe
/// (for instance because it reads what the recipe writes), every member and guest of that group
/// waits for the same recipes so no sibling builds it early.
fn propagate_group_waits(
    loaded: &Loaded,
    selection: &[String],
    waits: &mut BTreeMap<String, BTreeSet<String>>,
) {
    if waits.is_empty() {
        return;
    }
    let planned = fastgate_lang_rust::builds::group::loaded_for_run(loaded, selection);
    let mut groups: Vec<Vec<&str>> = Vec::new();
    for run in planned.config.runs.values() {
        let RunKind::Rust(test) = &run.kind else {
            continue;
        };
        let Some(group) = &test.build.group else {
            continue;
        };
        let mut members: Vec<&str> = group
            .members
            .iter()
            .map(String::as_str)
            .chain(group.guests.iter().map(|g| g.name.as_str()))
            .collect();
        members.sort_unstable();
        members.dedup();
        if !groups.contains(&members) {
            groups.push(members);
        }
    }
    for members in groups {
        let combined: BTreeSet<String> = members
            .iter()
            .filter_map(|name| waits.get(*name))
            .flatten()
            .cloned()
            .collect();
        if !combined.is_empty() {
            for name in members {
                waits
                    .entry(name.to_owned())
                    .or_default()
                    .extend(combined.iter().cloned());
            }
        }
    }
}

fn add(batch: &mut Batch, ran: &[StepReport]) {
    let reports = ran.iter().map(crate::runview::output::step);
    batch.steps.extend(reports);
    batch.warnings.extend(unkept(ran));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_waits_for_the_last_recipe_starts_once_its_threads_are_back() {
        let id = |name: &str| JobId::Target(name.into());
        let waits = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let mut awaited = Awaited {
            inner: awaited::Awaited {
                open: [(id("one"), waits(&["a"])), (id("both"), waits(&["a", "b"]))].into(),
                all: [id("one"), id("both")].into(),
                left: 2,
                free: BTreeSet::new(),
                run: None,
            },
            fresh_after_recipe: BTreeSet::new(),
        };
        assert!(awaited.looks_at(&id("other")) && !awaited.looks_at(&id("one")));
        awaited.ended("a");
        assert!(awaited.looks_at(&id("one")) && !awaited.looks_at(&id("both")));
        assert!(!awaited.looks_at(&id("other")), "it was looked at before");
        awaited.inner.free.clear();
        assert!(!awaited.holds(&id("one")) && awaited.holds(&id("both")));
        assert_eq!(
            awaited.take_waiting([&id("one")]),
            BTreeSet::from([id("one")])
        );
        assert!(awaited.take_waiting([&id("one")]).is_empty());
        awaited.ended("b");
        assert!(!awaited.looks_later());
        awaited.all_ended();
        assert!(awaited.looks_at(&id("both")));
    }
}
