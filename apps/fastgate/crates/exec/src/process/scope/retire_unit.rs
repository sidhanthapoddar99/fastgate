//! Retirement calls address a systemd activation, even if its unit name is reused.

use super::{invocation_path, manager_command};
use crate::client::{self, Capture, RunError, valid_invocation};
use rustix::fd::OwnedFd;
use serde::Deserialize;
use std::fmt;
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

const SERVICE: &str = "org.freedesktop.systemd1";
const ROOT: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const UNIT: &str = "org.freedesktop.systemd1.Unit";
const STOP_RETRY: Duration = Duration::from_millis(50);
const STOP_RETRY_WINDOW: Duration = Duration::from_secs(2);
const MIN_STOP_CALL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetirementStage {
    ManagerQuery,
    InvocationLookup,
    Pin,
    Kill,
    /// The manager refused Stop, or the request never left this process.
    Stop,
    /// A pending child unit start prevents the Stop transaction from being queued.
    StopChildStarting,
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
            Self::StopChildStarting => "manager Stop while a child unit is starting",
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

/// Whether `fields`, from `systemctl show` with `Job`, `LoadState`, `ActiveState`, `InvocationID`
/// and `ControlGroupId`, prove the unit has no activation, no queued job and no cgroup in systemd's
/// view: it is not loaded, or it is an inactive placeholder. A slice unit loads without a file,
/// so an inactive slice that never ran reads `loaded`. Its cgroup folder must still be checked,
/// because systemd can leave the folder of a slice that went inactive.
pub fn inactive_without_job(fields: &str) -> bool {
    client::property(fields, "Job") == Some("")
        && (client::property(fields, "LoadState") == Some("not-found")
            || (client::property(fields, "ActiveState") == Some("inactive")
                && client::property(fields, "InvocationID") == Some("")
                && client::property(fields, "ControlGroupId") == Some("0")))
}

/// GetUnitByInvocationID returns an object that stops resolving when the activation changes.
pub(super) fn object(invocation: &str, deadline: Instant) -> Result<String, String> {
    if !valid_invocation(invocation) {
        return Err("invalid systemd invocation ID".into());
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

/// Clear a failed activation without addressing any later activation of the same unit name.
pub fn reset_failed_invocation(invocation: &str, deadline: Instant) -> Result<(), String> {
    let path = object(invocation, deadline)?;
    if path != invocation_path::for_invocation(invocation)? {
        return Err("systemd did not return the requested invocation object".into());
    }
    call(&path, UNIT, "ResetFailed", &[] as &[&str], deadline).map(drop)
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

/// `parent` is the directory the runner cgroup was created in.
pub(super) fn stop_object(
    object: &str,
    group: &OwnedFd,
    parent: &std::path::Path,
    deadline: Instant,
) -> Result<(), String> {
    let group = group.try_clone().map_err(|e| e.to_string())?;
    let parent = parent.to_path_buf();
    let gone = crate::cgroup::within(deadline, move || {
        Ok(crate::cgroup::unlinked(&group, &parent))
    })
    .map_err(|e| format!("could not check the runner cgroup: {e}"))?;
    if gone {
        return Ok(());
    }
    retire_object_with(object, deadline, &|| false, request_kill, request_stop)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Kill and stop one invocation. The caller must still verify retirement through its original pin.
pub fn retire_invocation(
    invocation: &str,
    deadline: Instant,
) -> Result<StopSubmitted, RetirementError> {
    retire_invocation_unless(invocation, deadline, &|| false)
}

/// A caller that cannot wait may decline further Stop attempts after a known start conflict.
pub fn retire_invocation_unless(
    invocation: &str,
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
) -> Result<StopSubmitted, RetirementError> {
    let object = invocation_path::for_invocation(invocation)
        .map_err(|why| RetirementError::new(RetirementStage::InvocationLookup, why))?;
    retire_object_with(&object, deadline, stopped, request_kill, request_stop)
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
    stopped: &dyn Fn() -> bool,
    kill: impl FnOnce(&str, Instant) -> KillAttempt,
    mut stop: impl FnMut(&str, Instant) -> Result<(), RetirementError>,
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
    if let Err(mut error) = retry_stop(deadline, stopped, |cutoff| stop(object, cutoff)) {
        if let Some(kill) = kill_error {
            error.detail = format!("{}. Earlier {kill}", error.detail);
        }
        return Err(error);
    }
    Ok(StopSubmitted { kill_error })
}

/// A confirmed conflict queues no job. Keep `fail` mode and ask the same activation again
/// after systemd has had a chance to settle the start.
fn retry_stop(
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
    mut stop: impl FnMut(Instant) -> Result<(), RetirementError>,
) -> Result<(), RetirementError> {
    let mut refusal = match stop(deadline) {
        Err(error) if error.stage == RetirementStage::StopChildStarting => error,
        result => return result,
    };
    // Signal and Drop paths share this cap even when they have no cancellation predicate.
    let cutoff = deadline.min(Instant::now() + STOP_RETRY_WINDOW);
    let mut refused = 1;
    while cutoff.saturating_duration_since(Instant::now()) >= STOP_RETRY + MIN_STOP_CALL
        && !stopped()
    {
        std::thread::sleep(STOP_RETRY);
        if stopped() || cutoff.saturating_duration_since(Instant::now()) < MIN_STOP_CALL {
            break;
        }
        match stop(cutoff) {
            Err(error) if error.stage == RetirementStage::StopChildStarting => {
                refusal = error;
                refused += 1;
            }
            result => return result,
        }
    }
    refusal.detail = format!("{} (after {refused} refused attempts)", refusal.detail);
    Err(refusal)
}

fn request_kill(object: &str, deadline: Instant) -> KillAttempt {
    // A restarted unit can keep the same cgroup inode. The manager checks the invocation
    // when dispatching Kill, and the caller's pin proves whether the cgroup was unlinked.
    let mut command = command(object, UNIT, "Kill", &["si", "all", "9"], deadline);
    client::plain_busctl_stderr(&mut command);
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
    client::plain_busctl_stderr(&mut command);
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
            let stage = match client::manager_refusal(status, &stderr) {
                Some(message) if child_start_conflict(message) => {
                    RetirementStage::StopChildStarting
                }
                Some(message) if refusal_before_job(message) => RetirementStage::Stop,
                _ => RetirementStage::StopUnconfirmed,
            };
            (stage, method_failure("Stop", status, &stderr))
        }
        Err(RunError::NotSpawned(error) | RunError::Refused(error)) => {
            (RetirementStage::Stop, format!("busctl Stop: {error}"))
        }
        Err(RunError::Unconfirmed(error)) => (
            RetirementStage::StopUnconfirmed,
            format!("busctl Stop: {error}"),
        ),
    };
    Err(RetirementError::new(stage, why))
}

fn child_start_conflict(message: &str) -> bool {
    let Some((unit, child)) = message
        .strip_prefix("Transaction for ")
        .and_then(|message| {
            message.strip_suffix(" has 'start' job queued, but 'stop' is included in transaction).")
        })
        .and_then(|message| message.split_once("/stop is destructive ("))
    else {
        return false;
    };
    let Some(parent) = unit.strip_suffix(".slice") else {
        return false;
    };
    if !unit_name(unit) || !unit_name(child) {
        return false;
    }
    // Scope unit names are independent of the slice name. The manager's explicit
    // start/stop conflict names the scope pulled into this exact transaction.
    if let Some(name) = child.strip_suffix(".scope") {
        return !name.is_empty();
    }
    child.ends_with(".slice")
        && child
            .strip_prefix(parent)
            .is_some_and(|tail| tail.starts_with('-'))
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
        || client::manual_job_refusal(message).is_some_and(unit_name)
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
mod tests;
