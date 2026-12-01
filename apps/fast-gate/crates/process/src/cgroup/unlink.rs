//! Prove collection of an open cgroup directory.

use crate::deadline::MonotonicDeadline;
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::io;
use std::time::Duration;

const COLLECTION_GRACE: Duration = Duration::from_millis(200);
const COLLECTION_POLL: Duration = Duration::from_millis(1);
const MIN_PROBE_WINDOW: Duration = Duration::from_millis(1);

pub fn read_unlinked(group: &OwnedFd) -> io::Result<bool> {
    Ok(rustix::fs::fstat(group)?.st_nlink == 0)
}

/// Repeat the caller's bounded probe until it proves unlink or the caller ends the wait.
pub fn await_unlinked<E>(
    mut probe: impl FnMut() -> Result<bool, E>,
    mut retry: impl FnMut() -> bool,
) -> Result<bool, E> {
    let mut read_error = None;
    loop {
        match probe() {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error) => read_error = Some(error),
        }
        if !retry() {
            return read_error.map_or(Ok(false), Err);
        }
    }
}

pub fn retry_before(remaining: impl Fn() -> Duration, poll: Duration) -> bool {
    let Some(delay) = retry_delay(remaining(), poll) else {
        return false;
    };
    std::thread::sleep(delay);
    !remaining().is_zero()
}

pub fn retry_delay(remaining: Duration, poll: Duration) -> Option<Duration> {
    // In the last partial interval leave time on both sides of the next probe.
    (remaining > MIN_PROBE_WINDOW).then(|| poll.min(remaining / 2))
}

/// A counter can lose its file before the kernel unlinks its directory. Wait briefly for the
/// pinned directory to unlink, then check any name evidence the caller also needs.
pub fn collected(
    error: Option<Errno>,
    cutoff: Option<MonotonicDeadline>,
    probe: impl FnMut() -> io::Result<bool>,
    confirm: impl FnOnce() -> bool,
) -> bool {
    if !matches!(error, Some(Errno::NODEV | Errno::NOENT)) {
        return false;
    }
    let grace = MonotonicDeadline::after(COLLECTION_GRACE).expect("cgroup unlink grace");
    let end = cutoff.map_or(grace, |cutoff| cutoff.min(grace));
    !end.expired()
        && await_unlinked(probe, || retry_before(|| end.remaining(), COLLECTION_POLL))
            .unwrap_or(false)
        && !end.expired()
        && confirm()
        && !end.expired()
}
