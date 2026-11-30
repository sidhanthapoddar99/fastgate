//! Retirement calls address a systemd activation, even if its unit name is reused.

use super::manager_command;
use crate::client::{self, Capture, valid_invocation};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags};
use serde::Deserialize;
use std::io::Read;
use std::time::Duration;

const SERVICE: &str = "org.freedesktop.systemd1";
const ROOT: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const UNIT: &str = "org.freedesktop.systemd1.Unit";

/// GetUnitByInvocationID returns an object that stops resolving when the activation changes.
pub(super) fn object(invocation: &str) -> Result<String, String> {
    if !valid_invocation(invocation) {
        return Err("invalid runner slice invocation ID".into());
    }
    let mut args = vec!["ay".to_owned(), "16".to_owned()];
    for index in (0..invocation.len()).step_by(2) {
        let byte =
            u8::from_str_radix(&invocation[index..index + 2], 16).map_err(|e| e.to_string())?;
        args.push(byte.to_string());
    }
    let stdout = call(ROOT, MANAGER, "GetUnitByInvocationID", &args)?;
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
) -> Result<Vec<u8>, String> {
    let mut command = manager_command("busctl");
    command
        .args([
            "--user",
            "--timeout=5s",
            "--json=short",
            "call",
            SERVICE,
            object,
            interface,
            method,
        ])
        .args(arguments);
    let (status, stdout) = client::run(&mut command, Capture::Stdout, Duration::from_secs(5))
        .map_err(|e| format!("busctl {method}: {e}"))?;
    if status.success() {
        Ok(stdout)
    } else {
        Err(format!("busctl {method} for {object}: {status}"))
    }
}

pub(super) fn stop_object(object: &str, group: &OwnedFd) -> Result<(), String> {
    if !empty(group) {
        let _ = call(object, UNIT, "Kill", &["si", "all", "9"]);
    }
    call(object, UNIT, "Stop", &["s", "fail"]).map(|_| ())
}

fn empty(group: &OwnedFd) -> bool {
    let fd = rustix::fs::openat(
        group,
        "cgroup.events",
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    );
    fd.is_ok_and(|fd| {
        let mut events = String::new();
        std::fs::File::from(fd)
            .read_to_string(&mut events)
            .is_ok_and(|_| events.lines().any(|line| line == "populated 0"))
    })
}
