//! Work spread over threads: each item once, at most a given number at a time, the results in the
//! items' order. The lint engine runs units through it and the test-code rules run files.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `work` applied to each item on at most `threads` threads, the results in the items' order. A
/// panic in `work` is a panic here, so no item is ever left without its result.
pub fn each<T: Sync, R: Send>(
    items: &[T],
    threads: usize,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let slots: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    let lane = |_| {
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else { break };
            let r = work(item);
            slots.lock().unwrap_or_else(|p| p.into_inner())[at] = Some(r);
        }
    };
    if !items.is_empty() && workers(threads.clamp(1, items.len()), &lane) == 0 {
        lane(0);
    }
    slots
        .into_inner()
        .unwrap_or_else(|p| p.into_inner())
        .into_iter()
        .map(|r| r.expect("every item was worked, or a panic ended the scope"))
        .collect()
}

/// Runs as many lanes as the OS can start and joins them before returning.
pub fn workers(lanes: usize, work: &(impl Fn(usize) + Sync)) -> usize {
    launch_workers(lanes, work, |_| Ok(std::thread::Builder::new()))
}

fn launch_workers(
    lanes: usize,
    work: &(impl Fn(usize) + Sync),
    mut builder: impl FnMut(usize) -> std::io::Result<std::thread::Builder>,
) -> usize {
    std::thread::scope(|scope| {
        for lane in 0..lanes {
            let started =
                builder(lane).and_then(|thread| thread.spawn_scoped(scope, move || work(lane)));
            if started.is_err() {
                return lane;
            }
        }
        lanes
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_creation_failure_reduces_the_worker_count() {
        for cap in [0, 2] {
            let count = AtomicUsize::new(0);
            let launched = launch_workers(
                5,
                &|_| {
                    count.fetch_add(1, Ordering::Relaxed);
                },
                |lane| {
                    if lane >= cap {
                        return Err(std::io::Error::other("thread limit"));
                    }
                    Ok(std::thread::Builder::new())
                },
            );
            assert_eq!(launched, cap);
            assert_eq!(count.load(Ordering::Relaxed), cap);
        }
    }

    #[test]
    fn every_item_gives_its_result_in_order() {
        let items: Vec<u32> = (0..500).collect();
        let doubled = each(&items, 8, |n| n * 2);
        assert_eq!(doubled, items.iter().map(|n| n * 2).collect::<Vec<_>>());
        assert!(each(&[] as &[u32], 4, |n| *n).is_empty());
        let units = [(); 3];
        assert_eq!(each(&units, 2, |_| 1).len(), 3);
    }
}
