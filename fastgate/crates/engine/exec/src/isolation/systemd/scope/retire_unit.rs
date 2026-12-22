//! Retirement calls address a systemd activation, even if its unit name is reused.

use super::invocation_path;
use crate::isolation::outcome::{RetirementError, RetirementStage};
use crate::isolation::systemd::bus::{self, CallError, Method};
use crate::isolation::systemd::client::{self, valid_invocation};
use crate::isolation::systemd::{cgroup, scope_kills};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::time::{Duration, Instant};
use zbus::ObjectPath;

const STOP_RETRY: Duration = Duration::from_millis(50);
const STOP_RETRY_WINDOW: Duration = Duration::from_secs(2);
const MIN_STOP_CALL: Duration = Duration::from_millis(100);

/// The manager accepted Stop. Only a cgroup observation can prove it finished.
#[derive(Debug)]
pub struct StopSubmitted {
    pub kill_error: Option<RetirementError>,
}

/// Whether `fields`, the unit's properties `Job`, `LoadState`, `ActiveState`, `InvocationID`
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
    let id: Vec<u8> = (0..invocation.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&invocation[index..index + 2], 16))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let method = Method {
        object: bus::ROOT,
        interface: bus::MANAGER,
        name: "GetUnitByInvocationID",
    };
    let reply = bus::call(method, &(id,), deadline).map_err(|e| failure(method.name, &e))?;
    let body = reply.body();
    let path: ObjectPath<'_> = body
        .deserialize()
        .map_err(|e| format!("invalid systemd invocation object reply: {e}"))?;
    Ok(path.to_string())
}

/// Clear a failed activation without addressing any later activation of the same unit name.
pub fn reset_failed_invocation(invocation: &str, deadline: Instant) -> Result<(), String> {
    let path = object(invocation, deadline)?;
    if path != invocation_path::for_invocation(invocation)? {
        return Err("systemd did not return the requested invocation object".into());
    }
    let method = unit_method(&path, "ResetFailed");
    bus::call(method, &(), deadline)
        .map(drop)
        .map_err(|e| failure(method.name, &e))
}

/// The method `name` of the unit at `object`.
fn unit_method<'a>(object: &'a str, name: &'a str) -> Method<'a> {
    Method {
        object,
        interface: bus::UNIT,
        name,
    }
}

fn failure(method: &str, error: &CallError) -> String {
    format!("systemd {method}: {error}")
}

/// Only a live runner has kept the original pin since activation. A recovered claim
/// uses the manager's invocation check for Kill as well as Stop.
pub(super) fn stop_runner(
    object: &str,
    pin: &OwnedFd,
    deadline: Instant,
) -> Result<(), RetirementError> {
    stop_runner_with(object, pin, deadline, request_kill, request_stop)
}

enum PinKill {
    Sent,
    Unlinked,
}

fn kill_pinned(pin: &OwnedFd, deadline: Instant) -> std::io::Result<PinKill> {
    let pin = pin.try_clone()?;
    cgroup::within(deadline, move || match scope_kills::kill(&pin) {
        Ok(()) => Ok(PinKill::Sent),
        Err(e)
            if matches!(Errno::from_io_error(&e), Some(Errno::NODEV | Errno::NOENT))
                && cgroup::unlinked(&pin)? =>
        {
            Ok(PinKill::Unlinked)
        }
        Err(e) => Err(e),
    })
}

fn stop_runner_with(
    object: &str,
    pin: &OwnedFd,
    deadline: Instant,
    fallback: impl FnOnce(&str, Instant) -> KillAttempt,
    mut stop: impl FnMut(&str, Instant) -> Result<(), RetirementError>,
) -> Result<(), RetirementError> {
    // Leave most of the budget for a manager Kill and Stop if the kernel write stalls.
    let now = Instant::now();
    let cutoff = now + deadline.saturating_duration_since(now) / 4;
    match kill_pinned(pin, cutoff) {
        Ok(PinKill::Unlinked) => Ok(()),
        Ok(PinKill::Sent) => retry_stop(deadline, &|| false, |end| stop(object, end)),
        Err(_) => retire_object_with(object, deadline, &|| false, fallback, stop).map(|_| ()),
    }
}

pub(super) fn stop_object(
    object: &str,
    group: &OwnedFd,
    deadline: Instant,
) -> Result<(), RetirementError> {
    let unread = |e: std::io::Error| {
        let why = format!("could not check the runner cgroup: {e}");
        RetirementError::new(RetirementStage::UnlinkRead, why)
    };
    let group = group.try_clone().map_err(unread)?;
    let gone = cgroup::within(deadline, move || cgroup::unlinked(&group)).map_err(unread)?;
    if gone {
        return Ok(());
    }
    retire_object_with(object, deadline, &|| false, request_kill, request_stop).map(|_| ())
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
    let method = unit_method(object, "Kill");
    match bus::call(method, &("all", 9_i32), deadline) {
        Ok(_) => KillAttempt::Addressed,
        Err(CallError::Refused(why)) if unknown_kill_method(&why) => KillAttempt::Unavailable,
        Err(error) => KillAttempt::Failed(failure(method.name, &error)),
    }
}

fn unknown_kill_method(message: &str) -> bool {
    message == "Unknown method Kill or interface org.freedesktop.systemd1.Unit."
}

pub(super) fn request_stop(object: &str, deadline: Instant) -> Result<(), RetirementError> {
    stop_outcome(bus::call(unit_method(object, "Stop"), &("fail",), deadline).map(drop))
}

/// Only the manager's own refusal, or a request that never left, rules out a queued Stop job.
/// Every other failure may follow an accepted Stop, even one with no report.
pub fn stop_outcome(result: Result<(), CallError>) -> Result<(), RetirementError> {
    let Err(error) = result else {
        return Ok(());
    };
    let stage = match &error {
        CallError::Unsent(_) => RetirementStage::Stop,
        CallError::Refused(message) if child_start_conflict(message) => {
            RetirementStage::StopChildStarting
        }
        CallError::Refused(message) if refusal_before_job(message) => RetirementStage::Stop,
        CallError::Refused(_) | CallError::Unanswered(_) => RetirementStage::StopUnconfirmed,
    };
    Err(RetirementError::new(stage, failure("Stop", &error)))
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

#[cfg(test)]
mod tests;
