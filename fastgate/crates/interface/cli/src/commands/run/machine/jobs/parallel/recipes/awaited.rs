//! The leaves that wait for recipes which run beside the others, and their place in the run table.

use fastgate_workspace::config::JobId;
use std::collections::{BTreeMap, BTreeSet};

/// The leaves that wait for recipes which run beside the others.
#[derive(Default)]
pub(in super::super) struct Awaited {
    /// The recipes that each leaf still waits for.
    pub(super) open: BTreeMap<JobId, BTreeSet<String>>,
    /// The leaves whose recipes have all ended, until somebody looks for their passes.
    pub(super) free: BTreeSet<JobId>,
    /// Every leaf that waited.
    pub(super) all: BTreeSet<JobId>,
    /// How many recipes have not ended yet.
    pub(super) left: usize,
    /// One suite in the run table. Each command asks it for a slot.
    pub(super) run: Option<String>,
}

impl Awaited {
    pub(in super::super) fn cooking(&self) -> bool {
        self.run.is_some()
    }

    /// Whether the leaf may not start yet.
    pub(in super::super) fn holds(&self, id: &JobId) -> bool {
        self.open.contains_key(id) || self.free.contains(id)
    }

    /// Whether recipes ran beside the leaves.
    pub(in super::super) fn any(&self) -> bool {
        !self.all.is_empty()
    }

    /// Whether the look for passes that comes now is for the leaf: the first one takes all that wait
    /// for nothing, and a later one those that have just become free.
    pub(in super::super) fn looks_at(&self, id: &JobId) -> bool {
        match self.free.is_empty() {
            true => !self.open.contains_key(id),
            false => self.free.contains(id),
        }
    }

    /// Whether the look for passes that comes now is not the run's first.
    pub(in super::super) fn looks_later(&self) -> bool {
        !self.free.is_empty()
    }

    /// Notes that the recipe ended.
    ///
    /// What waits for the last one starts once all threads are back, a moment later. Otherwise it
    /// would have the few that are free now for as long as it runs.
    pub(super) fn ended(&mut self, recipe: &str) {
        self.left = self.left.saturating_sub(1);
        if self.left == 0 {
            return;
        }
        let free = self.open.extract_if(.., |_, recipes| {
            recipes.remove(recipe);
            recipes.is_empty()
        });
        self.free.extend(free.map(|(id, _)| id));
    }

    pub(super) fn all_ended(&mut self) {
        self.free.extend(std::mem::take(&mut self.open).into_keys());
    }
}

#[cfg(test)]
impl Awaited {
    /// Recipes that run and for which nobody waits.
    pub(in super::super) fn beside() -> Self {
        Self {
            left: 1,
            run: Some("recipes".into()),
            ..Self::default()
        }
    }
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
            left: 2,
            run: Some("recipes".into()),
            free: BTreeSet::new(),
        };
        assert!(awaited.looks_at(&id("other")) && !awaited.looks_at(&id("one")));
        awaited.ended("a");
        assert!(awaited.looks_at(&id("one")) && !awaited.looks_at(&id("both")));
        assert!(!awaited.looks_at(&id("other")), "it was looked at before");
        awaited.free.clear();
        assert!(!awaited.holds(&id("one")) && awaited.holds(&id("both")));
        awaited.ended("b");
        assert!(awaited.cooking() && !awaited.looks_later());
        awaited.all_ended();
        assert!(awaited.looks_at(&id("both")));
    }
}
