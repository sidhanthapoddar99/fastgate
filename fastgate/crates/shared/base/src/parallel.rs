//! Work over a list on the calling thread and scoped helpers, with the answers in the list's order.

use crate::sync::lock;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread::{Builder, Scope};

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

/// As [`ordered`], for items that are quick unless one has to wait for another program. The calling
/// thread works alone until `work` calls the function it is given, right before such a wait. Each
/// call starts one more helper, but none while the last one is still on its way. So a list whose
/// answers are at hand is done by the calling thread alone.
pub fn ordered_beside_waits<T: Sync, R: Send>(
    items: &[T],
    max_threads: usize,
    work: impl Fn(&T, &(dyn Fn() + Sync)) -> R + Sync,
) -> Vec<Option<R>> {
    let crew = Crew {
        list: List::of(items),
        work,
        helpers: max_threads.min(items.len()).saturating_sub(1),
        started: AtomicUsize::new(0),
        coming: AtomicBool::new(false),
    };
    std::thread::scope(|scope| crew.drain(scope));
    crew.list.answers()
}

/// Does `work` on the calling thread and `beside` on a helper meanwhile, for a `work` that waits for
/// another program. Without a helper, which the OS can refuse, `beside` comes after it.
pub fn along<A, B: Send>(work: impl FnOnce() -> A, beside: impl Fn() -> B + Sync) -> (A, B) {
    std::thread::scope(|scope| {
        let helper = Builder::new().spawn_scoped(scope, &beside);
        let done = work();
        let answer = helper.ok().and_then(|helper| helper.join().ok());
        // The panic of the helper comes out on this thread.
        (done, answer.unwrap_or_else(&beside))
    })
}

fn with_helpers<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
    helpers: impl Iterator<Item = std::io::Result<Builder>>,
) -> Vec<Option<R>> {
    let list = List::of(items);
    let drain = || list.drain(&work);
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
    list.answers()
}

/// Items that several threads take one after the other, each with the place of its answer.
struct List<'a, T, R> {
    items: &'a [T],
    next: AtomicUsize,
    slots: Vec<Mutex<Option<R>>>,
}

impl<'a, T, R> List<'a, T, R> {
    fn of(items: &'a [T]) -> Self {
        Self {
            items,
            next: AtomicUsize::new(0),
            slots: items.iter().map(|_| Mutex::new(None)).collect(),
        }
    }

    fn drain(&self, work: impl Fn(&T) -> R) {
        while let Some((item, slot)) = {
            let index = self.next.fetch_add(1, Ordering::Relaxed);
            self.items.get(index).zip(self.slots.get(index))
        } {
            // An item whose work panicked keeps `None`.
            if let Ok(outcome) = catch_unwind(AssertUnwindSafe(|| work(item))) {
                *lock(slot) = Some(outcome);
            }
        }
    }

    fn is_taken(&self) -> bool {
        self.next.load(Ordering::Relaxed) >= self.items.len()
    }

    fn answers(self) -> Vec<Option<R>> {
        let slots = self.slots.into_iter();
        slots
            .map(|slot| slot.into_inner().unwrap_or_else(PoisonError::into_inner))
            .collect()
    }
}

/// The threads of [`ordered_beside_waits`].
struct Crew<'a, T, R, W> {
    list: List<'a, T, R>,
    work: W,
    /// How many helpers may start.
    helpers: usize,
    started: AtomicUsize,
    /// Whether a helper was started and does not work yet.
    coming: AtomicBool,
}

impl<T: Sync, R: Send, W: Fn(&T, &(dyn Fn() + Sync)) -> R + Sync> Crew<'_, T, R, W> {
    fn drain<'scope, 'env>(&'env self, scope: &'scope Scope<'scope, 'env>) {
        let work = |item: &T| (self.work)(item, &|| self.help(scope));
        self.list.drain(work);
    }

    /// Starts one more helper. After the last one, or one that the OS refused, `coming` stays set and
    /// no other is tried.
    fn help<'scope, 'env>(&'env self, scope: &'scope Scope<'scope, 'env>) {
        if self.list.is_taken() || self.coming.swap(true, Ordering::Relaxed) {
            return;
        }
        if self.started.fetch_add(1, Ordering::Relaxed) < self.helpers {
            let _refused = Builder::new().spawn_scoped(scope, || {
                self.coming.store(false, Ordering::Relaxed);
                self.drain(scope);
            });
        }
    }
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
            let work = |item: &i32| {
                assert_ne!(*item, 1, "simulated");
                *item
            };
            let left = [Some(0), None, Some(2), Some(3)];
            assert_eq!(ordered(&[0, 1, 2, 3], threads, work), left);
            let waiting = |item: &i32, waits: &(dyn Fn() + Sync)| {
                waits();
                work(item)
            };
            let out = ordered_beside_waits(&[0, 1, 2, 3], threads, waiting);
            assert_eq!(out, left);
        }
    }

    /// Items that wait for each other finish only when each has a thread, and items that never wait
    /// stay on the calling thread.
    #[test]
    fn helpers_start_for_items_that_wait_and_only_for_them() {
        let items: Vec<usize> = (0..12).collect();
        let all = std::sync::Barrier::new(4);
        let out = ordered_beside_waits(&items[..4], 4, |item, waits| {
            waits();
            all.wait();
            *item
        });
        assert_eq!(out, [Some(0), Some(1), Some(2), Some(3)]);
        let own = std::thread::current().id();
        let out = ordered_beside_waits(&items, 4, |_, _| std::thread::current().id());
        assert_eq!(out, vec![Some(own); 12]);
    }

    #[test]
    fn work_that_waits_goes_on_while_a_helper_does_the_rest() {
        let (tell, told) = std::sync::mpsc::channel();
        let told = || told.recv_timeout(std::time::Duration::from_secs(20));
        let out = along(told, || tell.send(1).is_ok());
        assert_eq!(out, (Ok(1), true));
    }

    #[test]
    fn no_more_threads_work_than_allowed() {
        let items: Vec<usize> = (0..200).collect();
        let seen = Mutex::new(std::collections::HashSet::new());
        let out = ordered_beside_waits(&items, 3, |item, waits| {
            waits();
            std::thread::yield_now();
            lock(&seen).insert(std::thread::current().id());
            *item
        });
        assert_eq!(out, items.iter().copied().map(Some).collect::<Vec<_>>());
        assert!(lock(&seen).len() <= 3);
    }
}
