//! A map of values that one observation fills once each, across threads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// How many bytes one observation keeps in all. Past it, each read is the caller's alone.
const MOST_KEPT: usize = 128 << 20;

type Cell<V> = Arc<Mutex<Option<V>>>;

pub(super) struct Cells<V> {
    cells: Mutex<HashMap<PathBuf, Cell<V>>>,
    kept: AtomicUsize,
}

impl<V> Default for Cells<V> {
    fn default() -> Self {
        Self {
            cells: Mutex::default(),
            kept: AtomicUsize::new(0),
        }
    }
}

impl<V: Clone> Cells<V> {
    /// The value at `key`, made by `fill` the first time and kept when its `cost` fits what is
    /// left. A caller that asks while another fills waits for that answer. The map's lock is never
    /// held while a value is made, and an error is never kept.
    pub(super) fn get<E>(
        &self,
        key: &Path,
        fill: impl FnOnce() -> Result<V, E>,
        cost: impl FnOnce(&V) -> usize,
    ) -> Result<V, E> {
        let cell = {
            let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(cells.entry(key.to_owned()).or_default())
        };
        let mut slot = cell.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = &*slot {
            return Ok(value.clone());
        }
        let value = fill()?;
        let cost = cost(&value).min(MOST_KEPT + 1);
        let kept = self.kept.fetch_add(cost, Ordering::Relaxed) + cost;
        if kept <= MOST_KEPT {
            *slot = Some(value.clone());
        } else {
            self.kept.fetch_sub(cost, Ordering::Relaxed);
        }
        Ok(value)
    }
}
