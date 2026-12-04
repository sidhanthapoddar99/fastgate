//! A command within a supervised target, with bounded capture and retirement.

use super::{
    ByteBudget, CaseTrace, Failed, case_exec, case_group::CaseGroup, case_group::Pipes, drain,
};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Names the enclosing grant that a case may reuse after queue verification.
pub const CASE_LEASE_ENV: &str = "FASTGATE_LEASE_CASE";

pub struct RawOutput {
    /// PID of the child this capture started and reaped.
    pub pid: u32,
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub leaked: bool,
    /// A process outlived the grace without holding the case's output.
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
    placement: Option<(&CaseGroup<'_>, Option<CaseTrace>)>,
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
    let (placement, trace) = match placement {
        Some((group, trace)) => (Some(group), trace),
        None => (None, None),
    };
    let child = spawn(&mut command, deadline, placement, trace)?;
    let group = Pid::from_raw(child.id() as i32);
    let Some(placement) = placement else {
        // The wait keeps the group leader unreaped until after its last signal.
        return capture_child(child, &limits, started, bytes, || kill_group(group));
    };
    let pipes = match Pipes::of(&child) {
        Ok(pipes) => pipes,
        Err(why) => {
            reap_failed_monitor(child);
            return Err(Failed::Incomplete(format!(
                "could not identify the case pipes: {why}"
            )));
        }
    };
    capture_child(child, &limits, started, bytes, || {
        placement.kill_classified(&pipes)
    })
}

fn capture_child(
    child: Child,
    limits: &drain::Limits,
    started: Instant,
    bytes: ByteBudget,
    mut kill: impl FnMut() -> io::Result<bool>,
) -> Result<RawOutput, Failed> {
    let mut forced = Ok(false);
    let observed = drain::capture(child, limits, started, bytes, &mut || {
        forced = kill();
        forced.is_ok()
    });
    let result = match observed {
        Ok(observed) => finish(observed, limits.cap.expect("every case has a cap")),
        Err(error) => {
            reap_failed_monitor(error.child);
            Err(Failed::Incomplete(error.why))
        }
    };
    let survivors = forced.map_err(|why| {
        Failed::Incomplete(format!("could not retire the case process tree: {why}"))
    })?;
    result.map(|mut output| {
        output.survivors = survivors;
        output
    })
}

fn kill_group(group: Pid) -> io::Result<bool> {
    match killpg(group, Signal::SIGKILL) {
        Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(false),
        Err(why) => Err(why.into()),
    }
}

fn spawn(
    command: &mut Command,
    deadline: Instant,
    placement: Option<&CaseGroup<'_>>,
    trace: Option<CaseTrace>,
) -> Result<Child, Failed> {
    if let Some(group) = placement {
        return case_exec::spawn(command, group, deadline, trace).map_err(|why| {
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
    let pid = child.id();
    let status = child
        .wait()
        .map_err(|error| Failed::Incomplete(error.to_string()))?;
    if observed.abandoned {
        return Err(Failed::Incomplete(
            "the case left an open output stream".into(),
        ));
    }
    if matches!(
        observed.termination,
        drain::Termination::StartupCap | drain::Termination::WorkloadCap
    ) {
        return Err(Failed::Timeout(cap));
    }
    if let Some(why) = observed.unread {
        return Err(Failed::Incomplete(why));
    }
    let [stdout, stderr] = observed.captured;
    Ok(RawOutput {
        pid,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn case_cannot_pass_when_its_timeout_kill_fails_then_it_exits_zero() {
        // A fallback capture in a concurrent test owns every child it did not start, so this
        // case's shell lives under the shared child lease.
        let result = crate::process::tree::with_parallel_children(|| {
            let mut child = Command::new("/bin/sh")
                .args(["-ec", "read release; exit 0"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            let mut release = child.stdin.take().unwrap();
            let cap = Duration::from_millis(100);
            let limits = drain::Limits {
                cap: Some(cap),
                grace: Duration::ZERO,
            };
            capture_child(
                child,
                &limits,
                Instant::now(),
                ByteBudget::new(1024),
                || {
                    // The injected kernel write failure simulates a case leaving on its own
                    // after the cap, without an arbitrary sleep in the test.
                    release.write_all(b"release\n").unwrap();
                    Err(io::ErrorKind::PermissionDenied.into())
                },
            )
        })
        .unwrap();
        assert!(matches!(result, Err(Failed::Incomplete(_))));
    }
}
