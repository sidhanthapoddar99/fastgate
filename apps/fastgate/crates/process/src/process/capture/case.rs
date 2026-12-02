//! A command within a supervised target, with bounded capture and retirement.

use super::{ByteBudget, Failed, case_exec, case_group::CaseGroup, drain};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Names the enclosing grant that a case may reuse after queue verification.
pub const CASE_LEASE_ENV: &str = "FASTGATE_LEASE_CASE";

pub struct RawOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub leaked: bool,
    /// Processes still present after the case finished and its streams settled.
    pub survivors: bool,
}

/// Start and wait for one owned group inside the caller's target scope.
/// The caller must verify the whole target has no escaped descendants before using its results.
pub fn capture_case(
    command: Command,
    deadline: Instant,
    grace: Duration,
    bytes: ByteBudget,
) -> Result<RawOutput, Failed> {
    capture(command, deadline, grace, bytes, None)
}

pub(super) fn capture(
    mut command: Command,
    deadline: Instant,
    grace: Duration,
    bytes: ByteBudget,
    placement: Option<&CaseGroup<'_>>,
) -> Result<RawOutput, Failed> {
    let started = Instant::now();
    let cap = deadline.saturating_duration_since(started);
    if cap.is_zero() {
        return Err(Failed::Start(
            "the test deadline elapsed before launch".into(),
        ));
    }
    let limits = drain::Limits {
        cap: Some(cap),
        grace,
    };
    limits.check().map_err(Failed::Start)?;
    let child = spawn(&mut command, deadline, placement)?;
    let group = Pid::from_raw(child.id() as i32);
    // The wait keeps the group leader unreaped until after its last signal.
    let observed = drain::capture(child, &limits, started, bytes, &mut || {
        kill(placement, group)
    })
    .map_err(|error| {
        reap_failed_monitor(error.child);
        Failed::Incomplete(error.why)
    })?;
    finish(observed, cap)
}

fn kill(placement: Option<&CaseGroup<'_>>, group: Pid) -> bool {
    match placement {
        Some(placement) => placement.kill().is_ok(),
        None => matches!(
            killpg(group, Signal::SIGKILL),
            Ok(()) | Err(nix::errno::Errno::ESRCH)
        ),
    }
}

fn spawn(
    command: &mut Command,
    deadline: Instant,
    placement: Option<&CaseGroup<'_>>,
) -> Result<Child, Failed> {
    if let Some(group) = placement {
        return case_exec::spawn(command, group, deadline).map_err(|why| {
            Failed::Incomplete(format!("the case could not start in its cgroup: {why}"))
        });
    }
    command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    super::super::reaper::spawn(command).map_err(|error| Failed::Start(error.to_string()))
}

fn finish(mut observed: drain::Drained, cap: Duration) -> Result<RawOutput, Failed> {
    let mut child = observed
        .child
        .take()
        .ok_or_else(|| Failed::Incomplete("the case did not supply an owned exit".into()))?;
    if observed.unseen.is_some() {
        reap_failed_monitor(child);
        return Err(Failed::Incomplete(
            "the case exit could not be witnessed".into(),
        ));
    }
    let status = child
        .wait()
        .map_err(|error| Failed::Incomplete(error.to_string()))?;
    if observed.abandoned {
        return Err(Failed::Incomplete(
            "the case left an open output stream".into(),
        ));
    }
    if matches!(observed.termination, drain::Termination::WorkloadCap) {
        return Err(Failed::Timeout(cap));
    }
    if let Some(why) = observed.unread {
        return Err(Failed::Incomplete(why));
    }
    let [stdout, stderr] = observed.captured;
    Ok(RawOutput {
        status,
        stdout: stdout.unwrap_or_default(),
        stderr: stderr.unwrap_or_default(),
        leaked: matches!(observed.termination, drain::Termination::PipeGrace),
        survivors: false,
    })
}

fn reap_failed_monitor(child: Child) {
    // The target's supervisor retains the entire cgroup if this group cannot reap in time.
    let _ = super::owned::reap(child);
}
