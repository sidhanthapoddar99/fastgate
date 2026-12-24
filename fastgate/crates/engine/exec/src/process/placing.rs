//! The wait for systemd to place what starts. One manager serves every run of a user, so a busy one
//! answers late, which costs seconds. Only one that hangs costs the run.

use fastgate_base::{stop, sync::lock};
use std::cell::RefCell;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long systemd may take. A run ends without a result after that.
pub const PLACEMENT: Duration = Duration::from_secs(120);
/// How long it may take once this process was asked to end.
pub const AT_STOP: Duration = Duration::from_secs(20);
/// When a run says that it waits for systemd.
const LONG: Duration = Duration::from_secs(10);
/// How often a wait looks whether anybody still wants the start.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const LOOK: Duration = Duration::from_millis(100);

static TELL: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

/// `tell` hears once of a long wait.
pub fn on_long_wait(tell: impl Fn() + Send + 'static) {
    *lock(&TELL) = Some(Box::new(tell));
}

/// Tells of the wait since `began`, once it is long.
pub fn waits_since(began: Instant) {
    if began.elapsed() >= LONG {
        let tell = lock(&TELL).take();
        tell.into_iter().for_each(|tell| tell());
    }
}

/// The start that this thread makes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Start {
    began: Instant,
    looked: Instant,
    given_up: Box<dyn Fn() -> bool>,
}

thread_local!(static START: RefCell<Option<Start>> = const { RefCell::new(None) });

/// Runs `start`, which waits for systemd on this thread and gets the moment until which it may. A
/// request to end this process that comes meanwhile gives the start up.
pub fn placing<T>(start: impl FnOnce(Instant) -> T) -> T {
    let before = stop::asked();
    // What still starts at a stop ends a service, so it is not given up, and is not waited for longer.
    let most = if before { AT_STOP } else { PLACEMENT };
    let done = placing_until(
        move || !before && stop::asked(),
        || start(Instant::now() + most),
    );
    // Where the stop ends this process, it also reports it.
    super::owned::hold_if_stopping();
    done
}

/// Runs `start`, which waits for systemd on this thread, until `given_up` at most.
pub fn placing_until<T>(given_up: impl Fn() -> bool + 'static, start: impl FnOnce() -> T) -> T {
    let (began, given_up) = (Instant::now(), Box::new(given_up));
    let outer = START.replace(Some(Start {
        began,
        looked: began,
        given_up,
    }));
    let done = start();
    START.set(outer);
    done
}

/// How long the start of this thread has waited, for the message that ends it.
#[cfg(target_os = "linux")]
pub(crate) fn waited() -> String {
    use fastgate_base::{format::duration, time::millis};
    START.with_borrow(|start| {
        let waited = start.as_ref().map(|start| millis(start.began.elapsed()));
        waited.map_or_else(String::new, |ms| format!(" for {}", duration(ms)))
    })
}

/// How long a wait for systemd may sleep of what is `left`. `None` once the start is given up.
#[cfg(target_os = "linux")]
pub(crate) fn nap(left: Duration) -> Option<Duration> {
    START.with_borrow_mut(|start| {
        let Some(start) = start else {
            return Some(left);
        };
        if start.looked.elapsed() >= LOOK {
            start.looked = Instant::now();
            waits_since(start.began);
            if (start.given_up)() {
                return None;
            }
        }
        Some(left.min(LOOK))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn a_long_wait_is_told_once_and_a_short_one_never() {
        static TOLD: AtomicU32 = AtomicU32::new(0);
        on_long_wait(|| {
            TOLD.fetch_add(1, Ordering::Relaxed);
        });
        let now = Instant::now();
        waits_since(now);
        assert_eq!(TOLD.load(Ordering::Relaxed), 0);
        let before = now.checked_sub(LONG).expect("the machine runs longer");
        waits_since(before);
        waits_since(before);
        assert_eq!(TOLD.load(Ordering::Relaxed), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_wait_ends_once_its_start_is_given_up_and_no_other_wait_does() {
        let left = Duration::from_secs(60);
        let naps = || std::iter::repeat_with(|| nap(left)).inspect(|_| std::thread::sleep(LOOK));
        placing_until(
            || true,
            || {
                assert_eq!(naps().take(3).last(), Some(None));
                assert!(waited().starts_with(" for "), "{}", waited());
            },
        );
        assert!(naps().take(2).all(|nap| nap == Some(left)));
        assert_eq!(waited(), "");
    }
}
