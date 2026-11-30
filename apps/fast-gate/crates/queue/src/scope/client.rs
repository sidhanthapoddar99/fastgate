//! Use the queue operation's remaining budget for each user-manager call.

use fast_gate_process::client::{self, Capture};
use std::io;
use std::process::{Command, ExitStatus};
use std::time::Instant;

pub(super) fn deadline() -> Instant {
    crate::bounded_io::call_deadline().unwrap_or_else(client::default_deadline)
}

pub(super) fn run(cmd: &mut Command, deadline: Instant) -> io::Result<(ExitStatus, Vec<u8>)> {
    client::run_until(cmd, Capture::None, deadline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn launch_calls_share_the_supplied_deadline_without_an_extra_cap() {
        use crate::bounded_io::{MonotonicDeadline, call_cutoff, within_cutoff};
        let end = MonotonicDeadline::after(Duration::from_secs(30)).expect("outer cutoff");
        let earlier = MonotonicDeadline::after(Duration::from_secs(1)).expect("inner cutoff");
        within_cutoff(Some(end), || {
            assert_eq!(call_cutoff(), Some(end));
            assert!(deadline().saturating_duration_since(Instant::now()) > Duration::from_secs(29));
            within_cutoff(Some(earlier), || assert_eq!(call_cutoff(), Some(earlier)));
            assert_eq!(call_cutoff(), Some(end));
        });
    }
}
