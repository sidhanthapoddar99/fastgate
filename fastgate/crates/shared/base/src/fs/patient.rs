//! Trying a file again that another process has for a moment. Windows refuses to open or move such a
//! file, where the other systems let both go on.

use std::io;
use std::time::{Duration, Instant};

const LONGEST_PAUSE: Duration = Duration::from_millis(100);

/// Runs `step` again until `limit` has passed, as long as its error is one that `passes`. Any other
/// error ends it at once. The pauses grow, because most of these moments are short.
pub fn patient<T>(
    limit: Duration,
    passes: impl Fn(&io::Error) -> bool,
    mut step: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        match step() {
            Err(why) if passes(&why) && start.elapsed() < limit => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
            done => return done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use io::ErrorKind::{PermissionDenied, TimedOut};

    fn denied(why: &io::Error) -> bool {
        why.kind() == PermissionDenied
    }

    #[test]
    fn only_an_error_that_passes_is_tried_again_and_only_until_the_limit() {
        let mut calls = 0;
        let free = patient(Duration::from_secs(60), denied, || {
            calls += 1;
            match calls < 3 {
                true => Err(PermissionDenied.into()),
                false => Ok(calls),
            }
        });
        assert_eq!(free.expect("free at the third try"), 3);

        let mut calls = 0;
        let other = patient(Duration::from_secs(60), denied, || {
            calls += 1;
            Err::<(), _>(TimedOut.into())
        });
        assert_eq!(other.expect_err("another error ends it").kind(), TimedOut);
        assert_eq!(calls, 1);

        let still = patient(Duration::ZERO, denied, || {
            Err::<(), _>(PermissionDenied.into())
        });
        let still = still.expect_err("the limit ends it");
        assert_eq!(still.kind(), PermissionDenied);
    }
}
