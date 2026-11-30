//! Retirement calls address a systemd activation, even if its unit name is reused.

use super::manager_command;
use crate::client::{self, Capture, RunError, valid_invocation};
use rustix::fd::OwnedFd;
use serde::Deserialize;
use std::fmt;
use std::process::{Command, ExitStatus};
use std::time::Instant;

const SERVICE: &str = "org.freedesktop.systemd1";
const ROOT: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const UNIT: &str = "org.freedesktop.systemd1.Unit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetirementStage {
    ManagerQuery,
    InvocationLookup,
    Pin,
    Kill,
    /// The manager refused Stop, or the request never left this process.
    Stop,
    /// The request may have reached the manager, which may have queued the Stop job. Every failure
    /// that is not a known refusal is this one.
    StopUnconfirmed,
    PopulationRead,
    UnlinkRead,
    UnlinkWait,
    Submission,
}

impl fmt::Display for RetirementStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ManagerQuery => "manager query",
            Self::InvocationLookup => "invocation lookup",
            Self::Pin => "ownership pin",
            Self::Kill => "manager Kill",
            Self::Stop => "manager Stop",
            Self::StopUnconfirmed => "manager Stop without a confirmed reply",
            Self::PopulationRead => "cgroup population read",
            Self::UnlinkRead => "pinned cgroup unlink read",
            Self::UnlinkWait => "wait for the pinned cgroup to unlink",
            Self::Submission => "manager submission",
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct RetirementError {
    pub stage: RetirementStage,
    pub detail: String,
}

impl RetirementError {
    pub fn new(stage: RetirementStage, detail: impl Into<String>) -> Self {
        Self {
            stage,
            detail: detail.into(),
        }
    }

    /// A Stop job may be queued, so collection can still unlink the cgroup until the cutoff.
    pub fn stop_may_be_queued(&self) -> bool {
        self.stage == RetirementStage::StopUnconfirmed
    }
}

impl fmt::Display for RetirementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage, self.detail)
    }
}

impl std::error::Error for RetirementError {}

/// The manager accepted Stop. Only a cgroup observation can prove it finished.
#[derive(Debug)]
pub struct StopSubmitted {
    pub kill_error: Option<RetirementError>,
}

/// GetUnitByInvocationID returns an object that stops resolving when the activation changes.
pub(super) fn object(invocation: &str, deadline: Instant) -> Result<String, String> {
    if !valid_invocation(invocation) {
        return Err("invalid runner slice invocation ID".into());
    }
    let mut args = vec!["ay".to_owned(), "16".to_owned()];
    for index in (0..invocation.len()).step_by(2) {
        let byte =
            u8::from_str_radix(&invocation[index..index + 2], 16).map_err(|e| e.to_string())?;
        args.push(byte.to_string());
    }
    let stdout = call(ROOT, MANAGER, "GetUnitByInvocationID", &args, deadline)?;
    let reply: ObjectReply = serde_json::from_slice(&stdout).map_err(|e| e.to_string())?;
    if reply.signature != "o" {
        return Err("invalid systemd invocation object reply".into());
    }
    let [path] = reply.data;
    Ok(path)
}

#[derive(Deserialize)]
struct ObjectReply {
    #[serde(rename = "type")]
    signature: String,
    data: [String; 1],
}

fn call(
    object: &str,
    interface: &str,
    method: &str,
    arguments: &[impl AsRef<std::ffi::OsStr>],
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    let mut command = command(object, interface, method, arguments, deadline);
    let (status, stdout) = client::run_until(&mut command, Capture::Stdout, deadline)
        .map_err(|e| format!("busctl {method}: {e}"))?;
    if status.success() {
        Ok(stdout)
    } else {
        Err(format!("busctl {method} for {object}: {status}"))
    }
}

fn command(
    object: &str,
    interface: &str,
    method: &str,
    arguments: &[impl AsRef<std::ffi::OsStr>],
    deadline: Instant,
) -> Command {
    let mut command = manager_command("busctl");
    command
        .args([
            "--user",
            &client::busctl_timeout(deadline),
            "--json=short",
            "call",
            SERVICE,
            object,
            interface,
            method,
        ])
        .args(arguments);
    command
}

pub(super) fn stop_object(object: &str, group: &OwnedFd, deadline: Instant) -> Result<(), String> {
    let group = group.try_clone().map_err(|e| e.to_string())?;
    let gone = crate::cgroup::within(deadline, move || Ok(crate::cgroup::unlinked(&group)))
        .map_err(|e| format!("could not check the runner cgroup: {e}"))?;
    if gone {
        return Ok(());
    }
    retire_object_with(object, deadline, request_kill, request_stop)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Kill and stop one invocation. The caller must still verify retirement through its original pin.
pub fn retire_invocation(
    invocation: &str,
    deadline: Instant,
) -> Result<StopSubmitted, RetirementError> {
    let object = object(invocation, deadline)
        .map_err(|why| RetirementError::new(RetirementStage::InvocationLookup, why))?;
    retire_object_with(&object, deadline, request_kill, request_stop)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum KillAttempt {
    Addressed,
    Failed(String),
    Unavailable,
}

pub(super) fn retire_object_with(
    object: &str,
    deadline: Instant,
    kill: impl FnOnce(&str, Instant) -> KillAttempt,
    stop: impl FnOnce(&str, Instant) -> Result<(), RetirementError>,
) -> Result<StopSubmitted, RetirementError> {
    // Keep time in this same budget for Stop even if the kill helper stalls.
    let now = Instant::now();
    let kill_end = now + deadline.saturating_duration_since(now) / 2;
    let kill_error = match kill(object, kill_end) {
        KillAttempt::Addressed => None,
        KillAttempt::Failed(why) => Some(RetirementError::new(RetirementStage::Kill, why)),
        KillAttempt::Unavailable => {
            return Err(RetirementError::new(
                RetirementStage::Kill,
                "systemd does not support invocation-addressed Kill",
            ));
        }
    };
    if let Err(mut error) = stop(object, deadline) {
        if let Some(kill) = kill_error {
            error.detail = format!("{}. Earlier {kill}", error.detail);
        }
        return Err(error);
    }
    Ok(StopSubmitted { kill_error })
}

fn request_kill(object: &str, deadline: Instant) -> KillAttempt {
    let mut command = command(object, UNIT, "Kill", &["si", "all", "9"], deadline);
    command.env("LC_ALL", "C");
    match client::run_until(&mut command, Capture::Stderr, deadline) {
        Ok((status, stderr)) if !status.success() && unknown_kill_method(&stderr) => {
            KillAttempt::Unavailable
        }
        Ok((status, _)) if status.success() => KillAttempt::Addressed,
        Ok((status, stderr)) => KillAttempt::Failed(method_failure("Kill", status, &stderr)),
        Err(error) => KillAttempt::Failed(format!("busctl Kill: {error}")),
    }
}

fn unknown_kill_method(stderr: &[u8]) -> bool {
    std::str::from_utf8(stderr).is_ok_and(|text| {
        text.trim()
            == "Call failed: Unknown method Kill or interface org.freedesktop.systemd1.Unit."
    })
}

pub(super) fn request_stop(object: &str, deadline: Instant) -> Result<(), RetirementError> {
    let mut command = command(object, UNIT, "Stop", &["s", "fail"], deadline);
    command.env("LC_ALL", "C");
    stop_outcome(client::run_tracked_until(
        &mut command,
        Capture::Stderr,
        deadline,
    ))
}

/// Only the manager's own refusal, or a request that never left, rules out a queued Stop job.
/// Every other failure may follow an accepted Stop, even one with no report: busctl prints the
/// reply only after the call returned, and exits 1 when printing fails.
pub fn stop_outcome(
    result: Result<(ExitStatus, Vec<u8>), RunError>,
) -> Result<(), RetirementError> {
    let (stage, why) = match result {
        Ok((status, _)) if status.success() => return Ok(()),
        Ok((status, stderr)) => {
            let stage = if refused(status, &stderr) {
                RetirementStage::Stop
            } else {
                RetirementStage::StopUnconfirmed
            };
            (stage, method_failure("Stop", status, &stderr))
        }
        Err(RunError::NotSpawned(error)) => {
            (RetirementStage::Stop, format!("busctl Stop: {error}"))
        }
        Err(RunError::Unconfirmed(error)) => (
            RetirementStage::StopUnconfirmed,
            format!("busctl Stop: {error}"),
        ),
    };
    Err(RetirementError::new(stage, why))
}

/// busctl exits 1 after a single `Call failed: <message>` line when the manager answers with an
/// error. Each message accepted here comes from a check that systemd makes before it adds a job.
fn refused(status: ExitStatus, stderr: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(stderr) else {
        return false;
    };
    let mut lines = text.trim().lines();
    match (lines.next(), lines.next()) {
        (Some(line), None) if status.code() == Some(1) => line
            .strip_prefix("Call failed: ")
            .is_some_and(refusal_before_job),
        _ => false,
    }
}

/// The invocation's object no longer resolves, the unit is dead and failed to load, or the unit
/// refuses a manual stop. systemd checks each before it builds a transaction.
fn refusal_before_job(message: &str) -> bool {
    let between = |prefix: &str, suffix: &str| {
        message
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
    };
    between("No unit with the specified invocation ID ", " known.").is_some_and(valid_invocation)
        || between("Unit ", " not loaded.").is_some_and(unit_name)
        || between(
            "Operation refused, unit ",
            " may be requested by dependency only (it is configured to refuse manual start/stop).",
        )
        .is_some_and(unit_name)
}

/// A systemd unit name uses only these characters, so any other word in its place is not one of
/// the refusals above.
fn unit_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":-_.\\@".contains(&b))
}

fn method_failure(method: &str, status: ExitStatus, stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let detail = stderr.trim();
    if detail.is_empty() {
        format!("busctl {method}: {status}")
    } else {
        format!("busctl {method}: {status}: {detail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unavailable_invocation_kill_refuses_collection_and_has_no_fallback() {
        let invocation = "/org/freedesktop/systemd1/unit/invocation/old";
        let result = retire_object_with(
            invocation,
            Instant::now() + std::time::Duration::from_secs(1),
            |object, _| {
                assert_eq!(object, invocation);
                KillAttempt::Unavailable
            },
            |_, _| panic!("a refused Kill cannot request collection"),
        );
        let error = result.expect_err("retirement must remain unproved");
        assert_eq!(error.stage, RetirementStage::Kill);
        assert!(error.detail.contains("invocation-addressed Kill"));
    }

    #[test]
    fn an_unavailable_invocation_stop_leaves_retirement_unproved() {
        let invocation = "/org/freedesktop/systemd1/unit/invocation/old";
        let result = retire_object_with(
            invocation,
            Instant::now() + std::time::Duration::from_secs(1),
            |object, _| {
                assert_eq!(object, invocation);
                KillAttempt::Addressed
            },
            |object, _| {
                assert_eq!(object, invocation);
                Err(RetirementError::new(
                    RetirementStage::Stop,
                    "invocation-addressed Stop is unavailable",
                ))
            },
        );
        let error = result.expect_err("retirement must remain unproved");
        assert_eq!(error.stage, RetirementStage::Stop);
        assert!(error.detail.contains("invocation-addressed Stop"));
    }

    fn exited(code: i32) -> ExitStatus {
        std::os::unix::process::ExitStatusExt::from_raw(code << 8)
    }

    fn stop_stage(result: Result<(ExitStatus, Vec<u8>), RunError>) -> RetirementStage {
        stop_outcome(result).expect_err("failed Stop").stage
    }

    fn failed(code: i32, stderr: &str) -> Result<(ExitStatus, Vec<u8>), RunError> {
        Ok((exited(code), stderr.as_bytes().to_vec()))
    }

    #[test]
    fn a_manager_refusal_or_an_unsent_stop_cannot_have_queued_a_job() {
        for stderr in [
            "Call failed: No unit with the specified invocation ID 0123456789abcdef0123456789abcdef known.\n",
            "Call failed: Unit fast-gate.slice not loaded.\n",
            "Call failed: Operation refused, unit fast-gate-x@1.slice may be requested by dependency \
             only (it is configured to refuse manual start/stop).\n",
        ] {
            assert_eq!(
                stop_stage(failed(1, stderr)),
                RetirementStage::Stop,
                "{stderr}"
            );
        }
        let unsent = RunError::NotSpawned(std::io::Error::other("deadline elapsed"));
        assert_eq!(stop_stage(Err(unsent)), RetirementStage::Stop);
        assert_eq!(stop_outcome(Ok((exited(0), Vec::new()))), Ok(()));
    }

    #[test]
    fn every_other_failed_stop_may_have_queued_a_job() {
        let lost = RunError::Unconfirmed(std::io::Error::other("deadline elapsed"));
        let error = stop_outcome(Err(lost)).expect_err("lost reply");
        assert!(error.stop_may_be_queued(), "{error}");
        let refusal = "Call failed: Unit fast-gate.slice not loaded.\n";
        let then_more = format!("{refusal}Failed to dump DBus message to JSON object\n");
        for (code, stderr) in [
            (42, ""),
            (1, ""),
            // busctl prints an accepted reply only after the call has returned.
            (
                1,
                "Failed to dump DBus message to JSON object: Cannot allocate memory\n",
            ),
            (1, "Call failed: Connection timed out\n"),
            (1, "Call failed: Connection reset by peer\n"),
            (1, "Call failed: Remote peer disconnected\n"),
            (1, "Call failed: Cannot allocate memory\n"),
            (1, "Call failed: Access denied\n"),
            (1, "Call failed: Unit fast gate.slice not loaded.\n"),
            (
                1,
                "Call failed: No unit with the specified invocation ID old known.\n",
            ),
            (42, refusal),
            (1, then_more.as_str()),
        ] {
            assert_eq!(
                stop_stage(failed(code, stderr)),
                RetirementStage::StopUnconfirmed,
                "{code} {stderr}"
            );
        }
        let killed = std::os::unix::process::ExitStatusExt::from_raw(9);
        assert_eq!(
            stop_stage(Ok((killed, refusal.as_bytes().to_vec()))),
            RetirementStage::StopUnconfirmed
        );
    }

    #[test]
    fn only_an_unknown_kill_method_reports_that_kill_is_unavailable() {
        assert!(unknown_kill_method(
            b"Call failed: Unknown method Kill or interface org.freedesktop.systemd1.Unit.\n"
        ));
        assert!(!unknown_kill_method(b"Call failed: Unknown object."));
        assert!(!unknown_kill_method(b"Call failed: Access denied."));
    }
}
