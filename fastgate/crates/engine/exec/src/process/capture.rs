//! Captures complete native reports privately, within the runner's process supervisor: on Linux
//! in a slice or fastgate's own subreaped tree, elsewhere in a producer home of the session's own.

use super::room::Checked;
use super::{Retire, drain, owned};
use fastgate_diag::{Diagnostic, codes};
use std::time::{Duration, Instant};

mod budget;
#[cfg(not(target_os = "linux"))]
mod home;
#[cfg(target_os = "linux")]
mod launch;
#[cfg(target_os = "linux")]
mod linux;
pub mod locks;
mod sealed;
pub use budget::{ByteBudget, MAX_OUTPUT};
#[cfg(not(target_os = "linux"))]
pub use home::Session;
#[cfg(windows)]
pub(super) use home::settle_drained;
#[cfg(not(target_os = "linux"))]
pub(super) use home::stop_scopes;
#[cfg(target_os = "linux")]
pub use linux::Session;
#[cfg(target_os = "linux")]
mod retained;
#[cfg(target_os = "linux")]
pub use retained::ServerScope;
#[cfg(target_os = "linux")]
pub(crate) use retained::only_servers;

#[cfg(not(target_os = "linux"))]
pub struct ServerScope;

#[cfg(not(target_os = "linux"))]
impl Session {
    pub fn retain_server(&self, _: &fastgate_base::process::Identity) -> Option<ServerScope> {
        Some(ServerScope)
    }
}
#[cfg(target_os = "linux")]
pub(super) use linux::stop_scopes;
#[cfg(all(test, target_os = "linux"))]
use linux::*;

/// Only the location is shared by case workers. The parent retains
/// exclusive ownership of its retirement callback.
#[derive(Clone, Copy)]
pub struct Parent<'a>(Option<Option<&'a std::path::Path>>);

impl<'a> From<Option<&'a crate::isolation::Unit>> for Parent<'a> {
    fn from(unit: Option<&'a crate::isolation::Unit>) -> Self {
        Self(unit.map(crate::isolation::Unit::dir))
    }
}

/// How long a capture gives the command's descendants to retire after it exits.
pub const GRACE: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum Failed {
    Start(String),
    Refused(Box<Diagnostic>),
    /// The machine had no room for it within its limit, so nothing of it ran.
    NoRoom(Box<Diagnostic>),
    Timeout(Duration),
    Incomplete(String),
    /// Output decoding follows successful retirement and completion checks.
    InvalidText,
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// The enclosing lease authorizes each producer, including at the payload gate.
pub type WorkCheck<'a> = &'a (
        dyn Fn(
    owned::WorkPhase,
    Option<Instant>,
    &mut dyn FnMut() -> fastgate_diag::Result<()>,
) -> Checked
            + Sync
    );

/// Waits until the machine has room for the command, for at most `limit`. The command's own time
/// and limit begin only after that. The check says what it waited.
fn wait_for_room(check: Option<WorkCheck<'_>>, limit: Duration) -> Result<(), Failed> {
    let Some(check) = check else { return Ok(()) };
    let until = Instant::now().checked_add(limit);
    match check(owned::WorkPhase::Preflight, until, &mut || Ok(())) {
        Ok(_) => Ok(()),
        Err(why) if owned::launches_blocked() || why.code.id == codes::run::CANNOT_START.id => {
            Err(Failed::Start(why.cause))
        }
        Err(why) if until.is_some_and(|until| Instant::now() >= until) => Err(Failed::NoRoom(why)),
        Err(why) => Err(Failed::Refused(why)),
    }
}

/// Where an observed workload's output goes. Its supervisor settles the exit without reading it, so
/// whoever else still holds the output never changes how the command ended.
#[derive(Debug)]
pub enum Sink {
    /// The workload's stdout is its report, and its stderr goes nowhere. The file starts with a
    /// seal of `seal` bytes; what follows it is for the workload and no part of the seal.
    Report { file: std::fs::File, seal: usize },
    /// Both streams, in the order they were written.
    Both(std::fs::File),
    /// Both streams, for a workload that may print for as long as it lives. The caller reads the
    /// other end.
    Piped(std::io::PipeWriter),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ObservedExit {
    Exited(Option<i32>),
    Stopped,
}

/// Whether a capture showed its process tree retired before it returned. A capture that fails
/// after the proof, on an unread stream or bytes that are not text, still proved it; one that
/// fails before the proof, or because the proof could not be made, did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retired {
    Proved,
    Unproved,
}

/// What an observed, redirected capture gives: how it ended, the workload's wall time when it
/// started, and whether its tree was shown retired.
#[derive(Debug)]
pub struct ObservedRun {
    pub exit: Result<ObservedExit, Failed>,
    pub wall: Option<Duration>,
    pub retired: Retired,
}

fn text(bytes: Option<Vec<u8>>) -> Result<String, Failed> {
    String::from_utf8(
        bytes.ok_or_else(|| Failed::Incomplete("a tool stream did not reach EOF".into()))?,
    )
    .map_err(|_| Failed::InvalidText)
}

fn verify_completion(
    termination: drain::Termination,
    limit: Duration,
    retired: Retire,
    abandoned: bool,
) -> Result<(), Failed> {
    match (termination, retired) {
        (drain::Termination::StartupCap | drain::Termination::WorkloadCap, _) => {
            Err(Failed::Timeout(limit))
        }
        // A requested stop may need forced cleanup to finish retiring its tree.
        (drain::Termination::Natural | drain::Termination::Stopped, Retire::Clean)
        | (drain::Termination::Stopped, Retire::Killed)
            if !abandoned =>
        {
            Ok(())
        }
        _ => Err(leftovers()),
    }
}

fn leftovers() -> Failed {
    Failed::Incomplete("a process or its output survived the launcher".into())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
