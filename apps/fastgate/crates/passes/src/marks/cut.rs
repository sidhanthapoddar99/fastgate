//! A cut of the marks: the pointer, and for each asked recipe its quarantine and its attempts, and
//! for each asked key its refusal, read with no lock.
//!
//! A hit takes one cut before it reads the live tree (M1) and one after it has looked its keys up
//! (M2). The pointer only rises, and every mark is made once and kept for the life of its
//! generation, so a unit may be credited at an instant between the two when:
//! - both cuts read the pointer at the generation the handle opened, so no reset came between;
//! - the recipe's attempts are the same in both, so none began or ended between, and every one
//!   that began has ended, so no run of the recipe was in flight;
//! - the second cut finds no quarantine of the recipe and no refusal of the key, and a mark that
//!   existed at the first cut is still there at the second.
//!
//! Each unit is judged on its own marks, so a mark another unit's run writes meanwhile makes only
//! that unit miss.

use super::Attempts;
use crate::{Miss, Store};
use fastgate_tree::Digest;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkCut {
    /// The pinned directory of the generation, so two projects' cuts cannot be mixed.
    identity: (u64, u64),
    /// The generation of the handle that took the cut.
    opened: u64,
    /// The generation the pointer named.
    pointer: u64,
    recipes: BTreeMap<Digest, Recipe>,
    /// Whether each asked key is refused.
    keys: BTreeMap<Digest, bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Recipe {
    quarantined: bool,
    attempts: Attempts,
}

impl Store {
    /// Takes a cut of the marks of the recipes `weak` and the strong keys `keys`. A first cut, taken
    /// before the keys are known, may ask no key.
    pub fn cut(&self, weak: &[Digest], keys: &[Digest]) -> fastgate_diag::Result<MarkCut> {
        let pointer = self.live_generation()?;
        let mut recipes = BTreeMap::new();
        for w in weak {
            let recipe = Recipe {
                quarantined: self.is_quarantined(w)?,
                attempts: self.attempts(w)?,
            };
            recipes.insert(*w, recipe);
        }
        let mut refused = BTreeMap::new();
        for k in keys {
            refused.insert(*k, self.is_refused(k)?);
        }
        Ok(MarkCut {
            identity: self.live.identity,
            opened: self.generation(),
            pointer,
            recipes,
            keys: refused,
        })
    }
}

impl MarkCut {
    /// Whether a unit of recipe `weak` with strong key `key` may be credited at an instant between
    /// this cut, the first, and `later`, the second.
    pub fn admits(&self, later: &MarkCut, weak: &Digest, key: &Digest) -> Result<(), Miss> {
        self.admits_recipe(later, weak)?;
        match (self.keys.get(key), later.keys.get(key)) {
            (_, None) => Err(Miss::Unread),
            (Some(true), _) | (_, Some(true)) => Err(Miss::Refused),
            (_, Some(false)) => Ok(()),
        }
    }

    /// Whether the two cuts leave this recipe clear, even when no strong key could be computed.
    pub fn admits_recipe(&self, later: &MarkCut, weak: &Digest) -> Result<(), Miss> {
        if self.identity != later.identity {
            return Err(Miss::Unread);
        }
        let live = |cut: &MarkCut| cut.pointer == cut.opened;
        if !live(self) || !live(later) || self.opened != later.opened {
            return Err(Miss::Reset);
        }
        let (Some(first), Some(second)) = (self.recipes.get(weak), later.recipes.get(weak)) else {
            return Err(Miss::Unread);
        };
        if first.attempts != second.attempts {
            return Err(Miss::Moved);
        }
        if !second.attempts.is_resolved() {
            return Err(Miss::Unresolved);
        }
        if first.quarantined || second.quarantined {
            return Err(Miss::Quarantined);
        }
        Ok(())
    }

    /// The generation the pointer named when the cut was taken.
    pub fn generation(&self) -> u64 {
        self.pointer
    }
}
