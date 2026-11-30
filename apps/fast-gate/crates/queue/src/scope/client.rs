//! Use the shorter startup deadline when a queue operation has one.

use fast_gate_process::client::{self, Capture};
use std::io;
use std::process::{Command, ExitStatus};
use std::time::Duration;

pub(super) const TIMEOUT: Duration = Duration::from_secs(15);

pub(super) fn run(cmd: &mut Command, timeout: Duration) -> io::Result<(ExitStatus, Vec<u8>)> {
    client::run(cmd, Capture::None, crate::bounded_io::remaining(timeout))
}
