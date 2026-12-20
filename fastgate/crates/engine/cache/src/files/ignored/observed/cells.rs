//! Maps of values that one observation fills once each, across threads, within one budget.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// What a kept value costs beside its own bytes: its key's map slot, its cell and its lock.
const SLOT: usize = 128;

type Cell<V> = Arc<Mutex<Slot<V>>>;

/// One key's value, once made and kept. A cell whose filler kept nothing is gone from the map, and
/// a caller that waited on it makes its own value without keeping it.
struct Slot<V> {
    value: Option<V>,
    gone: bool,
}

impl<V> Default for Slot<V> {
    fn default() -> Self {
        Self {
            value: None,
            gone: false,
        }
    }
}

/// How many bytes every map of one observation keeps in all.
pub(super) struct Budget {
    kept: AtomicUsize,
    most: usize,
}

impl Budget {
    pub(super) fn new(most: usize) -> Self {
        Self {
            kept: AtomicUsize::new(0),
            most,
        }
    }

    fn full(&self) -> bool {
        self.kept.load(Ordering::Relaxed) >= self.most
    }

    /// Takes `cost` from what is left, or nothing when it does not fit.
    fn charge(&self, cost: usize) -> bool {
        if cost > self.most {
            return false;
        }
        let kept = self.kept.fetch_add(cost, Ordering::Relaxed) + cost;
        if kept > self.most {
            self.kept.fetch_sub(cost, Ordering::Relaxed);
            return false;
        }
        true
    }

    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.kept.load(Ordering::Relaxed)
    }
}

pub(super) struct Cells<V> {
    cells: Mutex<HashMap<PathBuf, Cell<V>>>,
}

impl<V> Default for Cells<V> {
    fn default() -> Self {
        Self {
            cells: Mutex::default(),
        }
    }
}

impl<V: Clone> Cells<V> {
    /// The value at `key`, made by `fill` the first time and kept when `cost` and the key's own
    /// slot fit `budget`. A caller that asks while another fills waits for that answer. The map's
    /// lock is never held while a value is made. A key whose value was not kept leaves the map, so
    /// an error, a value too large or a full budget holds nothing.
    pub(super) fn get<E>(
        &self,
        budget: &Budget,
        key: &Path,
        fill: impl FnOnce() -> Result<V, E>,
        cost: impl FnOnce(&V) -> usize,
    ) -> Result<V, E> {
        let cell = {
            let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
            match cells.get(key) {
                Some(cell) => Arc::clone(cell),
                None if budget.full() => {
                    drop(cells);
                    return fill();
                }
                None => Arc::clone(cells.entry(key.to_owned()).or_default()),
            }
        };
        let mut slot = cell.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = &slot.value {
            return Ok(value.clone());
        }
        if slot.gone {
            drop(slot);
            return fill();
        }
        let made = fill();
        let kept = made.as_ref().is_ok_and(|value| {
            let cost = cost(value).saturating_add(key.as_os_str().len() + SLOT);
            budget.charge(cost) && slot.value.replace(value.clone()).is_none()
        });
        if !kept {
            // Marked while its lock is held, so no caller waiting on it fills it after this.
            slot.gone = true;
            self.forget(key, &cell);
        }
        made
    }

    /// Takes the cell at `key` out of the map, unless another cell took its place. The caller
    /// holds the cell's lock; `get` never holds the map's lock while it waits for a cell's, so the
    /// two locks are never taken in the other order.
    fn forget(&self, key: &Path, cell: &Cell<V>) {
        let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
        if cells.get(key).is_some_and(|known| Arc::ptr_eq(known, cell)) {
            cells.remove(key);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.cells.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests;
