//! The recipes that the run's leaves need. A leaf starts as soon as those that it waits for have
//! ended, and one that waits for none starts at once: the key of a target holds what they made, so
//! nobody looks for its pass before.

use super::{
    AtomicBool, Batch, Driver, Failure, Ordering, WorkerEvent, fault, mpsc, output_fault, prepare,
    services, thread,
};
use crate::commands::recipes::{Due, Kitchen, shown, unkept};
use crate::frame::events::seen::Seen;
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed as Folder;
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
    /// The recipes that each leaf still waits for.
    open: BTreeMap<JobId, BTreeSet<String>>,
    /// The leaves whose recipes have all ended, until somebody looks for their passes.
    free: BTreeSet<JobId>,
    /// Every leaf that waited for a recipe (beside or synchronously).
    all: BTreeSet<JobId>,
    /// Leaves whose recipes ended and that have not yet competed in a launch wave.
    fresh_after_recipe: BTreeSet<JobId>,
    /// How many recipes have not ended yet.
    left: usize,
}

impl Awaited {
    /// Whether the leaf may not start yet.
    pub(super) fn holds(&self, id: &JobId) -> bool {
        self.open.contains_key(id) || self.free.contains(id)
    }

    /// Whether recipes ran for any leaf (beside or synchronously).
    pub(super) fn any(&self) -> bool {
        !self.all.is_empty()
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
            .retain(|id| self.open.contains_key(id) || self.free.contains(id));
        waiting
    }

    /// Whether the look for passes that comes now is for the leaf: the first one takes all that wait
    /// for nothing, and a later one those that have just become free.
    pub(super) fn looks_at(&self, id: &JobId) -> bool {
        match self.free.is_empty() {
            true => !self.open.contains_key(id),
            false => self.free.contains(id),
        }
    }

    /// Whether the look for passes that comes now is not the run's first.
    pub(super) fn looks_later(&self) -> bool {
        !self.free.is_empty()
    }

    /// What waits for the last one starts once all threads are back, a moment later. Otherwise it
    /// would have the few that are free now for as long as it runs.
    fn ended(&mut self, recipe: &str) {
        self.left = self.left.saturating_sub(1);
        if self.left == 0 {
            return;
        }
        let free = self.open.extract_if(.., |_, recipes| {
            recipes.remove(recipe);
            recipes.is_empty()
        });
        for (id, _) in free {
            self.fresh_after_recipe.insert(id.clone());
            self.free.insert(id);
        }
    }

    fn all_ended(&mut self) {
        for id in std::mem::take(&mut self.open).into_keys() {
            self.fresh_after_recipe.insert(id.clone());
            self.free.insert(id);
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
        let left: Vec<&JobId> = left.filter(|id| !answered(id.run_name())).collect();
        let names = || left.iter().map(|id| id.run_name());
        let stopped = || self.interrupt.requested();
        let due = self.kitchen((dir, self.width), &stopped, |kitchen| kitchen.look(names()))?;
        if due.is_empty() {
            return Ok(None);
        }
        let config = &work.loaded.config;
        let beside = self.parallel
            && self.width > 1
            && !left.iter().any(|id| prepare::needs_steps(config, id));
        let mut waits = due.awaited(work.loaded, names());
        propagate_group_waits(work.loaded, work.selection, &mut waits);
        if beside && waits.len() < left.len() {
            let open = left.iter().filter_map(|id| {
                let recipes = waits.remove(id.run_name())?;
                Some(((*id).clone(), recipes))
            });
            let open: BTreeMap<_, _> = open.collect();
            batch.recipes = Awaited {
                all: open.keys().cloned().collect(),
                left: due.count(),
                free: BTreeSet::new(),
                fresh_after_recipe: BTreeSet::new(),
                open,
            };
            return Ok(Some(due));
        }
        let waited: Vec<JobId> = left
            .iter()
            .filter(|id| waits.contains_key(id.run_name()))
            .map(|id| (*id).clone())
            .collect();
        let ran = self.kitchen((dir, self.width), &stopped, |kitchen| {
            kitchen.cook(due, &|name, told| self.show(name, told))
        })?;
        add(batch, &ran);
        if !ran.is_empty() {
            for id in waited {
                batch.recipes.all.insert(id.clone());
                batch.recipes.fresh_after_recipe.insert(id);
            }
        }
        Ok(None)
    }

    /// Starts the recipes on a thread of their own. They hold half of the run's threads, rounded
    /// down, because a suite starts on no less than half beside work whose end nobody knows.
    pub(super) fn cook_beside<'scope, 'env>(
        &'env self,
        scope: &'scope thread::Scope<'scope, 'env>,
        batch: &mut Batch,
        (due, dir): (Due, &'env Folder),
        (send, abort): (mpsc::Sender<WorkerEvent>, &'env AtomicBool),
    ) -> Result<(), Failure> {
        let (run, width) = (RunId::generate(), batch.width / 2);
        self.fund_steps(batch, run.as_str(), width)?;
        batch.preparing = Some((width, run.clone()));
        let cook = move || {
            let stopped = || self.stop_for(&run) || abort.load(Ordering::Acquire);
            let tells = |name: &str, told| {
                self.show(name, told);
                if told != Told::Starts {
                    let _ = send.send(WorkerEvent::Made(name.to_owned()));
                }
            };
            let cook = || self.kitchen((dir, width), &stopped, |kitchen| kitchen.cook(due, &tells));
            let ended = catch_unwind(AssertUnwindSafe(cook));
            let ended = ended.unwrap_or_else(|_| Err(fault("the recipes' supervisor panicked")));
            let _ = send.send(WorkerEvent::Cooked(Box::new(ended)));
        };
        let started = thread::Builder::new().spawn_scoped(scope, cook);
        started.map(drop).map_err(output_fault)
    }

    /// A recipe ended or stays as it is. Behind one that failed, a leaf's own worker says so.
    pub(super) fn recipe_ended(batch: &mut Batch, recipe: &str) {
        batch.recipes.ended(recipe);
    }

    /// All recipes have ended, so their threads are free. An error leaves these held, because a
    /// process of a recipe may live on.
    pub(super) fn recipes_ended(batch: &mut Batch, ended: Cooked) -> Result<(), Failure> {
        let held = batch.preparing.take();
        add(batch, &ended?);
        if let Some((_, run)) = held {
            batch.suites.end(run.as_str(), None).map_err(fault)?;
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
            open: [(id("one"), waits(&["a"])), (id("both"), waits(&["a", "b"]))].into(),
            all: [id("one"), id("both")].into(),
            fresh_after_recipe: BTreeSet::new(),
            left: 2,
            free: BTreeSet::new(),
        };
        assert!(awaited.looks_at(&id("other")) && !awaited.looks_at(&id("one")));
        awaited.ended("a");
        assert!(awaited.looks_at(&id("one")) && !awaited.looks_at(&id("both")));
        assert!(!awaited.looks_at(&id("other")), "it was looked at before");
        awaited.free.clear();
        assert!(!awaited.holds(&id("one")) && awaited.holds(&id("both")));
        awaited.ended("b");
        assert!(!awaited.looks_later());
        awaited.all_ended();
        assert!(awaited.looks_at(&id("both")));
    }
}
