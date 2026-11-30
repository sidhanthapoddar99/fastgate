//! Retirement calls address a systemd activation, even if its unit name is reused.

use super::manager_command;
use crate::cgroup;
use crate::client::{self, Capture, valid_invocation};
use rustix::fd::OwnedFd;
use serde::Deserialize;
use std::io;
use std::process::Command;
use std::time::{Duration, Instant};

const SERVICE: &str = "org.freedesktop.systemd1";
const ROOT: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const UNIT: &str = "org.freedesktop.systemd1.Unit";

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
    let empty = crate::cgroup::within(deadline, move || Ok(empty(&group)))
        .map_err(|e| format!("could not read the runner cgroup: {e}"))?;
    if !empty {
        let _ = call(object, UNIT, "Kill", &["si", "all", "9"], deadline);
    }
    request_stop(object, deadline)
}

/// Kill and stop one invocation. The caller must still verify retirement through its original pin.
pub fn retire_invocation(
    group: &OwnedFd,
    invocation: &str,
    deadline: Instant,
) -> Result<(), String> {
    retire_invocation_with(group, invocation, deadline, request_kill, fallback_kill)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum KillAttempt {
    Addressed,
    Unavailable,
}

pub(super) fn retire_invocation_with(
    group: &OwnedFd,
    invocation: &str,
    deadline: Instant,
    kill: impl FnOnce(&str, Instant) -> KillAttempt,
    fallback: impl FnOnce(&OwnedFd, &str, Instant) -> io::Result<()>,
) -> Result<(), String> {
    let object = object(invocation, deadline)?;
    // Keep time in this same budget for Stop even if the kill helper stalls.
    let now = Instant::now();
    let kill_end = now + deadline.saturating_duration_since(now) / 2;
    if kill(&object, kill_end) == KillAttempt::Unavailable {
        let _ = fallback(group, invocation, kill_end);
    }
    request_stop(&object, deadline)
}

fn request_kill(object: &str, deadline: Instant) -> KillAttempt {
    let mut command = command(object, UNIT, "Kill", &["si", "all", "9"], deadline);
    command.env("LC_ALL", "C");
    match client::run_until(&mut command, Capture::Stderr, deadline) {
        Ok((status, stderr)) if !status.success() && unknown_kill_method(&stderr) => {
            KillAttempt::Unavailable
        }
        _ => KillAttempt::Addressed,
    }
}

fn unknown_kill_method(stderr: &[u8]) -> bool {
    std::str::from_utf8(stderr).is_ok_and(|text| {
        text.trim()
            == "Call failed: Unknown method Kill or interface org.freedesktop.systemd1.Unit."
    })
}

fn fallback_kill(group: &OwnedFd, invocation: &str, deadline: Instant) -> io::Result<()> {
    let end = deadline.min(Instant::now() + Duration::from_secs(2));
    let group = group.try_clone()?;
    let invocation = invocation.to_owned();
    cgroup::within(end, move || {
        cgroup::kill_pinned_invocation(&group, &invocation, end)
    })
}

fn request_stop(object: &str, deadline: Instant) -> Result<(), String> {
    call(object, UNIT, "Stop", &["s", "fail"], deadline).map(|_| ())
}

fn empty(group: &OwnedFd) -> bool {
    match crate::cgroup::retirement_file(group, "cgroup.events") {
        Ok(None) => true,
        Ok(Some(events)) => events.lines().any(|line| line == "populated 0"),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::unknown_kill_method;

    #[test]
    fn an_unknown_activation_or_denied_kill_does_not_enable_the_raw_fallback() {
        assert!(unknown_kill_method(
            b"Call failed: Unknown method Kill or interface org.freedesktop.systemd1.Unit.\n"
        ));
        assert!(!unknown_kill_method(b"Call failed: Unknown object."));
        assert!(!unknown_kill_method(b"Call failed: Access denied."));
    }
}
