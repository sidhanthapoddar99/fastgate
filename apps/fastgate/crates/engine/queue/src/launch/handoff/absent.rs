//! The payload gate on a platform with no abstract socket and no peer credentials on a local
//! socket. No gate can be prepared or reached here, so every start through one fails, and a value
//! that would prove a verified peer cannot exist.

use crate::machine::units::systemd::client;
pub(super) use crate::machine::units::systemd::client::stop;
use fastgate_base::deadline::MonotonicDeadline;
use std::ffi::OsString;
use std::io;
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

pub(super) const PAYLOAD: &str = "--fastgate-payload";
pub(super) const FOREGROUND: &str = "--fastgate-foreground";
pub(crate) const SPAWN_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(5);
const ABSENT: &str = "this platform has no launch handoff socket";

fn absent() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, ABSENT)
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "launch handoff deadline elapsed")
}

/// A value no code can make.
#[derive(Debug)]
enum Never {}

pub(super) fn spawn(cmd: Command, deadline: Option<Instant>) -> io::Result<Child> {
    spawn_if(cmd, deadline, || true)
}

pub(super) fn spawn_if(
    cmd: Command,
    deadline: Option<Instant>,
    permitted: impl FnOnce() -> bool + Send + 'static,
) -> io::Result<Child> {
    let limit = Instant::now() + SPAWN_TIMEOUT;
    client::spawn_if(cmd, deadline.map_or(limit, |end| end.min(limit)), permitted)
}

/// A child that never received startup permission must exit before its room is given back. It
/// is this process's own unreaped child, so its ID cannot pass to another process before the
/// wait here reaps it.
pub(super) fn retire_unsubmitted(mut child: Child, deadline: Option<Instant>) -> io::Result<()> {
    let limit = deadline.map_or(SPAWN_TIMEOUT, |end| {
        SPAWN_TIMEOUT.min(end.saturating_duration_since(Instant::now()))
    });
    child.kill()?;
    let end = Instant::now() + limit;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= end {
            let _ = std::thread::Builder::new().spawn(move || child.wait());
            return Err(timeout());
        }
        std::thread::sleep(POLL);
    }
}

/// The starter's side of the foreground permission. None can listen here.
#[derive(Debug)]
pub(super) struct Foreground {
    pub(super) name: String,
    never: Never,
}

impl Foreground {
    pub(super) fn listen(ack: &std::path::Path, asked: Arc<AtomicBool>) -> io::Result<Self> {
        let _ = (ack, asked);
        Err(absent())
    }

    pub(super) fn answer(&self, launcher: u32) -> io::Result<bool> {
        let _ = launcher;
        match self.never {}
    }

    pub(super) fn exited_within(
        &self,
        pinned: &crate::machine::procs::Pinned,
        wait: Duration,
    ) -> io::Result<bool> {
        let _ = (pinned, wait);
        match self.never {}
    }
}

pub(super) fn foreground_permits(name: &str, deadline: Option<Instant>) -> io::Result<bool> {
    let _ = (name, deadline);
    Err(absent())
}

/// The launcher's side of the payload gate. None can be prepared here.
pub(super) struct Handoff(Never);

impl Handoff {
    pub(super) fn prepare(receipt: &std::path::Path) -> io::Result<Self> {
        let _ = receipt;
        Err(absent())
    }

    pub(super) fn command(&self, launcher: &[OsString], argv: &[OsString]) -> Command {
        let _ = (launcher, argv);
        match self.0 {}
    }

    pub(super) fn peer(self, expected: u32, deadline: Option<Instant>) -> io::Result<Pending> {
        let _ = (expected, deadline);
        match self.0 {}
    }
}

/// A verified gate waiting for its byte. None exists here.
pub(super) struct Pending(Never);

impl Pending {
    pub(super) fn authorize(self) -> io::Result<ExecProof> {
        match self.0 {}
    }
}

/// The proof that the payload was executed. None exists here.
pub(super) struct ExecProof {
    pub(super) released: MonotonicDeadline,
    never: Never,
}

impl ExecProof {
    pub(super) fn confirm(self) -> io::Result<bool> {
        match self.never {}
    }
}

/// The payload gate's own process: it has no gate to wait on here, so it never runs the payload.
pub(super) fn run(args: &[OsString]) -> i32 {
    let _ = args;
    3
}
