//! The leaves that wait for recipes which run beside the others, and the parts of the run's threads
//! that these recipes hold.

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
    /// The parts of the run's threads that the recipes hold, each under its name in the run's table:
    /// one for each recipe that is still to end, as far as the threads go.
    pub(super) parts: Vec<String>,
}

impl Awaited {
    /// Whether recipes run beside the leaves now.
    pub(in super::super) fn cooking(&self) -> bool {
        !self.parts.is_empty()
    }

    /// How many parts of the run's threads the recipes still hold.
    pub(in super::super) fn parts(&self) -> usize {
        self.parts.len()
    }

    /// Whether the leaf may not start yet.
    pub(in super::super) fn holds(&self, id: &JobId) -> bool {
        self.open.contains_key(id) || self.free.contains(id)
    }

    /// Whether the leaf had to wait for a recipe, so nothing that was found before counts for it.
    pub(in super::super) fn waited(&self, id: &JobId) -> bool {
        self.all.contains(id)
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

    /// Notes that the recipe ended, and gives the part of the threads that the others leave.
    ///
    /// What waits for the last one starts once all threads are back, a moment later. Otherwise it
    /// would have the few that are free now for as long as it runs.
    pub(super) fn ended(&mut self, recipe: &str) -> Option<String> {
        self.left = self.left.saturating_sub(1);
        if self.left == 0 {
            return None;
        }
        let free = self.open.extract_if(.., |_, recipes| {
            recipes.remove(recipe);
            recipes.is_empty()
        });
        self.free.extend(free.map(|(id, _)| id));
        let left = self.left;
        let more = self.parts.len() > left;
        more.then(|| self.parts.pop()).flatten()
    }

    pub(super) fn all_ended(&mut self) {
        self.free.extend(std::mem::take(&mut self.open).into_keys());
    }
}

/// The `width` threads of so many `recipes` in even parts, the largest first, because the last part
/// to go back is the first one. Each has a thread at least, so there can be fewer parts than recipes.
pub(super) fn parts(width: u32, recipes: usize) -> impl Iterator<Item = u32> {
    let recipes = u32::try_from(recipes).unwrap_or(u32::MAX);
    let count = recipes.clamp(1, width.max(1));
    let (each, over) = (width / count, width % count);
    (0..count).map(move |at| each + u32::from(at < over))
}

#[cfg(test)]
impl Awaited {
    /// Recipes that run and for which nobody waits.
    pub(in super::super) fn beside() -> Self {
        Self {
            left: 1,
            parts: vec!["recipes".into()],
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
            parts: vec!["first".into(), "second".into()],
            free: BTreeSet::new(),
        };
        assert!(awaited.looks_at(&id("other")) && !awaited.looks_at(&id("one")));
        assert_eq!(awaited.ended("a").as_deref(), Some("second"));
        assert!(awaited.looks_at(&id("one")) && !awaited.looks_at(&id("both")));
        assert!(!awaited.looks_at(&id("other")), "it was looked at before");
        awaited.free.clear();
        assert!(!awaited.holds(&id("one")) && awaited.holds(&id("both")));
        assert_eq!(awaited.ended("b"), None, "its part goes back at the end");
        assert!(awaited.cooking() && !awaited.looks_later());
        awaited.all_ended();
        assert!(awaited.looks_at(&id("both")));
    }

    #[test]
    fn the_threads_of_the_recipes_go_back_with_each_one_that_no_other_needs() {
        let of = |width, recipes| parts(width, recipes).collect::<Vec<_>>();
        assert_eq!(of(8, 3), [3, 3, 2]);
        assert_eq!(of(8, 1), [8]);
        assert_eq!(of(2, 5), [1, 1], "each part is one thread at least");
        let mut awaited = Awaited {
            left: 4,
            parts: vec!["first".into(), "second".into()],
            ..Awaited::default()
        };
        let ended = ["a", "b", "c", "d"].map(|recipe| awaited.ended(recipe));
        assert_eq!(ended, [None, None, Some("second".to_owned()), None]);
        assert!(awaited.cooking());
    }
}
