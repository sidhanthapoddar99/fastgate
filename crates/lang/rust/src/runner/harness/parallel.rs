//! Independent calls on a bounded set of threads, with each result kept in its call's place.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct InOrder<R> {
    /// One slot per call, in call order. A slot is empty when its call never started.
    pub done: Vec<Option<R>>,
    /// The panic of the earliest call that panicked, for the caller to resume.
    pub panic: Option<Box<dyn Any + Send>>,
}

/// Runs `call` for each index below `count`, with up to `width` running at once, the caller's
/// own thread among them. Calls start in index order. A call that reports a failure, or panics,
/// stops every later call: one not yet started never starts, and the stop check handed to one
/// already running answers true from then on. Earlier calls run on, because their results come
/// first.
pub(super) fn in_order<R: Send>(
    count: usize,
    width: usize,
    call: impl Fn(usize, &dyn Fn() -> bool) -> (R, bool) + Sync,
) -> InOrder<R> {
    let next = AtomicUsize::new(0);
    // The index of the earliest call that failed so far; `count` while none has.
    let failed = AtomicUsize::new(count);
    let slots: Vec<Mutex<Option<R>>> = (0..count).map(|_| Mutex::new(None)).collect();
    let panics: Mutex<Option<(usize, Box<dyn Any + Send>)>> = Mutex::new(None);
    let work = || {
        loop {
            let index = next.fetch_add(1, Ordering::AcqRel);
            let stopped = || failed.load(Ordering::Acquire) < index;
            if index >= count || stopped() {
                break;
            }
            match catch_unwind(AssertUnwindSafe(|| call(index, &stopped))) {
                Ok((result, failure)) => {
                    if failure {
                        failed.fetch_min(index, Ordering::AcqRel);
                    }
                    *lock(&slots[index]) = Some(result);
                }
                Err(payload) => {
                    failed.fetch_min(index, Ordering::AcqRel);
                    let mut first = lock(&panics);
                    if first.as_ref().is_none_or(|(earlier, _)| index < *earlier) {
                        *first = Some((index, payload));
                    }
                }
            }
        }
    };
    std::thread::scope(|scope| {
        for helper in 1..width.min(count) {
            // A helper that cannot start leaves its share to the threads that did.
            let started = std::thread::Builder::new()
                .name(format!("rust-list-{helper}"))
                .spawn_scoped(scope, work);
            if started.is_err() {
                break;
            }
        }
        work();
    });
    InOrder {
        done: slots
            .into_iter()
            .map(|slot| slot.into_inner().unwrap_or_else(|e| e.into_inner()))
            .collect(),
        panic: panics
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .map(|(_, payload)| payload),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Condvar;
    use std::time::Duration;

    /// Each call waits until `width` calls are inside at once, so it returns true only when
    /// that many really ran together.
    fn meet(width: usize) -> impl Fn(usize, &dyn Fn() -> bool) -> (bool, bool) + Sync {
        let inside = (Mutex::new(0usize), Condvar::new());
        move |_, _| {
            let (count, arrived) = &inside;
            let mut count = lock(count);
            *count += 1;
            arrived.notify_all();
            let (count, timeout) = arrived
                .wait_timeout_while(count, Duration::from_secs(20), |count| *count < width)
                .unwrap();
            drop(count);
            (!timeout.timed_out(), false)
        }
    }

    #[test]
    fn calls_overlap_up_to_the_width() {
        let ran = in_order(8, 4, meet(4));
        assert!(ran.panic.is_none());
        assert_eq!(ran.done.len(), 8);
        assert!(
            ran.done.iter().all(|met| *met == Some(true)),
            "{:?}",
            ran.done
        );
    }

    #[test]
    fn results_keep_call_order_whatever_order_calls_end_in() {
        let ran = in_order(6, 3, |index, _| {
            std::thread::sleep(Duration::from_millis(5 * (6 - index as u64)));
            (index * 10, false)
        });
        assert_eq!(ran.done, (0..6).map(|i| Some(i * 10)).collect::<Vec<_>>());
    }

    #[test]
    fn a_failure_stops_the_calls_not_yet_started() {
        let ran = in_order(5, 1, |index, _| (index, index == 1));
        assert_eq!(ran.done, [Some(0), Some(1), None, None, None]);
    }

    #[test]
    fn a_panic_is_kept_for_the_caller() {
        let ran = in_order(2, 2, |index, _| {
            if index == 0 {
                std::thread::sleep(Duration::from_millis(50));
                panic!("listing call panicked");
            }
            (index, false)
        });
        assert_eq!(ran.done, [None, Some(1)]);
        let payload = ran.panic.expect("the panic");
        assert_eq!(
            payload.downcast_ref::<&str>(),
            Some(&"listing call panicked")
        );
    }

    /// A flag one call raises and another waits for, up to a bound so a broken pool fails the
    /// test instead of hanging it.
    #[derive(Default)]
    struct Flag(Mutex<bool>, Condvar);

    impl Flag {
        fn raise(&self) {
            *lock(&self.0) = true;
            self.1.notify_all();
        }

        fn wait(&self) -> bool {
            let (raised, _) = self
                .1
                .wait_timeout_while(lock(&self.0), Duration::from_secs(20), |raised| !*raised)
                .unwrap();
            *raised
        }
    }

    /// Waits until `stop` answers true, up to a bound, and says whether it did.
    fn stopped_within_bound(stop: &dyn Fn() -> bool) -> bool {
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while !stop() {
            if std::time::Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// Call 0 ends, by failing or by panicking, only once call 1 runs; call 1 then waits to be
    /// told to stop. Gives call 1's result: whether it was stopped.
    fn later_call_told_to_stop(panics: bool) -> InOrder<bool> {
        let running = Flag::default();
        in_order(3, 2, |index, stop| {
            if index == 0 {
                assert!(running.wait(), "call 1 never started");
                if panics {
                    panic!("an earlier call panicked");
                }
                return (true, true);
            }
            running.raise();
            (stopped_within_bound(stop), false)
        })
    }

    #[test]
    fn a_failure_stops_later_calls_already_running() {
        let ran = later_call_told_to_stop(false);
        assert!(ran.panic.is_none());
        assert_eq!(ran.done, [Some(true), Some(true), None]);
    }

    #[test]
    fn a_panic_stops_later_calls_already_running() {
        let ran = later_call_told_to_stop(true);
        assert!(ran.panic.is_some());
        assert_eq!(ran.done, [None, Some(true), None]);
    }

    #[test]
    fn a_failure_never_stops_an_earlier_call() {
        let later_ended = Flag::default();
        let ran = in_order(2, 2, |index, stop| {
            if index == 1 {
                later_ended.raise();
                return (false, true);
            }
            assert!(later_ended.wait(), "call 1 never ended");
            // The pool records call 1's failure just after call 1 returns; wait for that first.
            std::thread::sleep(Duration::from_millis(20));
            (stop(), false)
        });
        assert_eq!(ran.done, [Some(false), Some(false)]);
    }

    #[test]
    fn no_calls_start_no_threads() {
        let ran = in_order(0, 8, |_, _| -> ((), bool) { unreachable!() });
        assert!(ran.done.is_empty() && ran.panic.is_none());
    }
}
