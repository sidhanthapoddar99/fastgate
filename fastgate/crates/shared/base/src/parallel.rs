//! Work over a list on the calling thread and scoped helpers, with the answers in the list's order.

use crate::sync::lock;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::Builder;

/// Runs `work` over `items` on the calling thread and up to `max_threads - 1` scoped helpers, in
/// `items` order. A helper the OS refuses to start is done without, because the calling thread
/// finishes whatever is left. An item whose work panicked answers `None`, and only that item.
pub fn ordered<T: Sync, R: Send>(
    items: &[T],
    max_threads: usize,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<Option<R>> {
    let helpers = max_threads.min(items.len()).saturating_sub(1);
    with_helpers(items, work, (0..helpers).map(|_| Ok(Builder::new())))
}

fn with_helpers<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
    helpers: impl Iterator<Item = std::io::Result<Builder>>,
) -> Vec<Option<R>> {
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let drain = || {
        while let Some((item, slot)) = {
            let index = next.fetch_add(1, Ordering::Relaxed);
            items.get(index).zip(slots.get(index))
        } {
            // An item whose work panicked keeps `None`.
            if let Ok(outcome) = catch_unwind(AssertUnwindSafe(|| work(item))) {
                *lock(slot) = Some(outcome);
            }
        }
    };
    std::thread::scope(|scope| {
        for helper in helpers {
            if helper
                .and_then(|thread| thread.spawn_scoped(scope, drain))
                .is_err()
            {
                break;
            }
        }
        drain();
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_helper_leaves_its_items_to_the_threads_that_run() {
        let items: Vec<usize> = (0..12).collect();
        for started in [0, 2] {
            let helpers = (0..7).map(|lane| {
                if lane < started {
                    Ok(Builder::new())
                } else {
                    Err(std::io::Error::other("thread limit"))
                }
            });
            let out = with_helpers(&items, |item| item * 2, helpers);
            let doubled: Vec<_> = items.iter().map(|item| Some(item * 2)).collect();
            assert_eq!(out, doubled);
        }
    }

    #[test]
    fn a_panic_fails_its_own_item_only() {
        for threads in [1, 4] {
            let out = ordered(&[0, 1, 2, 3], threads, |item| {
                assert_ne!(*item, 1, "simulated");
                *item
            });
            assert_eq!(out, [Some(0), None, Some(2), Some(3)]);
        }
    }
}
