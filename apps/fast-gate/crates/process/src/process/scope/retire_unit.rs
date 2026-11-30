//! Retirement calls address a systemd activation, even if its unit name is reused.

use super::manager_command;
use crate::client::{self, Capture, valid_invocation};
use rustix::fd::OwnedFd;
use serde::Deserialize;
use std::time::Instant;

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
    let (status, stdout) = client::run_until(&mut command, Capture::Stdout, deadline)
        .map_err(|e| format!("busctl {method}: {e}"))?;
    if status.success() {
        Ok(stdout)
    } else {
        Err(format!("busctl {method} for {object}: {status}"))
    }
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

/// Ask systemd to collect the named invocation after its pinned tree was killed. The invocation
/// object stops resolving when the activation changes, even if the unit name was reused.
pub fn collect_invocation(invocation: &str, deadline: Instant) -> Result<(), String> {
    let object = object(invocation, deadline)?;
    request_stop(&object, deadline)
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
