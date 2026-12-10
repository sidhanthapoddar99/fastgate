//! A stop request read from a mark on disk. A process that no signal or console event can reach,
//! such as a coordinator started in a process group of its own, learns that its run was
//! cancelled by checking the run's cancel mark, and settles its own partial results before its
//! launcher ends its tree.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How often the mark is checked.
pub(crate) const EVERY: Duration = Duration::from_millis(100);

/// Sets `asked` once `marked` reads true, checking every `every` on a thread of its own. The
/// thread ends when the mark is seen or when `asked` has no other owner left, so a dropped
/// request leaves nothing running. A mark that cannot be read counts as not written: the
/// launcher's own stop still ends the run.
pub(crate) fn watch(
    asked: &Arc<AtomicBool>,
    every: Duration,
    mut marked: impl FnMut() -> bool + Send + 'static,
) -> io::Result<()> {
    let flag = Arc::downgrade(asked);
    std::thread::Builder::new()
        .name("fastgate-cancel-mark".into())
        .spawn(move || {
            while let Some(asked) = flag.upgrade() {
                if marked() {
                    asked.store(true, Ordering::Relaxed);
                    return;
                }
                drop(asked);
                std::thread::sleep(every);
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    fn until(limit: Duration, done: impl Fn() -> bool) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        done()
    }

    #[test]
    fn a_written_mark_asks_for_a_stop() {
        let asked = Arc::new(AtomicBool::new(false));
        let mark = Arc::new(AtomicBool::new(false));
        let seen = mark.clone();
        watch(&asked, EVERY, move || seen.load(Ordering::Relaxed)).expect("watching");
        std::thread::sleep(EVERY * 2);
        assert!(!asked.load(Ordering::Relaxed), "no mark, no stop");
        mark.store(true, Ordering::Relaxed);
        assert!(until(Duration::from_secs(5), || asked.load(Ordering::Relaxed)));
    }

    #[test]
    fn the_watch_ends_once_the_request_is_dropped() {
        let asked = Arc::new(AtomicBool::new(false));
        let checks = Arc::new(AtomicUsize::new(0));
        let counted = checks.clone();
        watch(&asked, Duration::from_millis(1), move || {
            counted.fetch_add(1, Ordering::Relaxed);
            false
        })
        .expect("watching");
        assert!(until(Duration::from_secs(5), || checks
            .load(Ordering::Relaxed)
            > 0));
        drop(asked);
        std::thread::sleep(Duration::from_millis(20));
        let settled = checks.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(
            checks.load(Ordering::Relaxed),
            settled,
            "a dropped request is not watched"
        );
    }
}
