//! Prove collection of an open cgroup directory.

use rustix::fd::OwnedFd;
use std::io;
use std::time::Duration;

const MIN_PROBE_WINDOW: Duration = Duration::from_millis(1);

pub(crate) fn read_unlinked(group: &OwnedFd) -> io::Result<bool> {
    Ok(rustix::fs::fstat(group)?.st_nlink == 0)
}

/// Repeat the caller's bounded probe until it proves unlink or the caller ends the wait.
pub(crate) fn await_unlinked<E>(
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

pub(crate) fn retry_before(remaining: impl Fn() -> Duration, poll: Duration) -> bool {
    let Some(delay) = retry_delay(remaining(), poll) else {
        return false;
    };
    std::thread::sleep(delay);
    !remaining().is_zero()
}

pub(crate) fn retry_delay(remaining: Duration, poll: Duration) -> Option<Duration> {
    // In the last partial interval leave time on both sides of the next probe.
    (remaining > MIN_PROBE_WINDOW).then(|| poll.min(remaining / 2))
}
