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
        let end = Instant::now() + Duration::from_secs(30);
        crate::bounded_io::within(Some(end), || {
            assert_eq!(deadline(), end);
            let earlier = end - Duration::from_secs(29);
            crate::bounded_io::within(Some(earlier), || assert_eq!(deadline(), earlier));
            assert_eq!(deadline(), end);
        });
    }
}
