//! How worn a disk says it is, asked of the `udisks` service.
//!
//! The service reads the disk's health log as root and answers any user. It is asked with password
//! prompts off and is not started when it is not running, so a question here never opens a dialog.

use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";

/// What a disk says of its own life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wear {
    /// The part of its promised life it has used. It can pass 100.
    pub percent_used: u64,
    /// Bytes written in its whole life.
    pub written: u64,
}

/// Why the wear is unknown, and the command that would make it known, when there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub reason: String,
    pub fix: Option<String>,
}

/// The longest the questions about one disk may take together.
const LIMIT: Duration = Duration::from_secs(2);

/// Which stream of the helper is read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stream {
    Answer,
    Refusal,
}

/// The wear of the disk the kernel calls `name`. It starts a helper and can take [`LIMIT`] when
/// the service hangs, so a run never asks it.
pub fn wear(name: &str) -> Result<Wear, Unread> {
    if !Path::new("/sys/block").join(name).exists() {
        return Err(unread("fastgate reads a disk's wear only on Linux"));
    }
    let end = Instant::now() + LIMIT;
    read(name, &|call| ask("busctl", call, end))
}

fn unread(reason: impl Into<String>) -> Unread {
    Unread {
        reason: reason.into(),
        fix: None,
    }
}

fn read(name: &str, ask: &dyn Fn(&[&str]) -> Result<Value, Unread>) -> Result<Wear, Unread> {
    if !name.starts_with("nvme") {
        return Err(unread(format!(
            "{name} is not an NVMe disk, and other disks report their wear each in their own way"
        )));
    }
    let block = format!("{ROOT}/block_devices/{name}");
    let drive = ask(&[
        "get-property",
        SERVICE,
        &block,
        &format!("{SERVICE}.Block"),
        "Drive",
    ])?;
    let drive = drive["data"]
        .as_str()
        .filter(|path| path.starts_with(&format!("{ROOT}/drives/")))
        .ok_or_else(|| unread(format!("the udisks service names no drive for {name}")))?;
    let health = ask(&[
        "call",
        SERVICE,
        drive,
        &format!("{SERVICE}.NVMe.Controller"),
        "SmartGetAttributes",
        "a{sv}",
        "1",
        "auth.no_user_interaction",
        "b",
        "true",
    ])?;
    let number = |key: &str| health["data"][0][key]["data"].as_u64();
    match (number("percent_used"), number("total_data_written")) {
        (Some(percent_used), Some(written)) => Ok(Wear {
            percent_used,
            written,
        }),
        _ => Err(unread(format!("{name} does not report its wear"))),
    }
}

/// Asks over the system bus, giving up at `end` even when `busctl` ignores its own time limit.
fn ask(program: &str, call: &[&str], end: Instant) -> Result<Value, Unread> {
    let command = || {
        let mut command = Command::new(program);
        command
            .args([
                "--system",
                "--allow-interactive-authorization=no",
                "--auto-start=no",
                "--json=short",
            ])
            .args(call);
        command
    };
    let failed = |e: std::io::Error| {
        unread(match e.kind() {
            std::io::ErrorKind::TimedOut => format!(
                "the udisks service did not answer within {} seconds",
                LIMIT.as_secs()
            ),
            _ => format!("`busctl` could not ask the udisks service: {e}"),
        })
    };
    let (status, said) = super::host::bus(command(), Stream::Answer, end).map_err(failed)?;
    if !status.success() {
        // One call keeps one stream, so the reason of a refusal is asked for on its own.
        let (_, why) = super::host::bus(command(), Stream::Refusal, end).map_err(failed)?;
        return Err(refused(&String::from_utf8_lossy(&why)));
    }
    serde_json::from_slice(&said).map_err(|e| {
        unread(format!(
            "the udisks service's answer could not be read: {e}"
        ))
    })
}

/// What a refusal means to a person. The service's own words are kept when nothing better is known.
fn refused(said: &str) -> Unread {
    let said = said.trim();
    if ["Destination does not exist", "not provided", "activat"]
        .iter()
        .any(|sign| said.contains(sign))
    {
        return Unread {
            reason: "the udisks service is not running".into(),
            fix: Some("sudo systemctl enable --now udisks2".into()),
        };
    }
    unread(format!("the udisks service did not answer: {said}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_nvme_disk_gives_its_wear_and_lifetime_bytes() {
        let ask = |call: &[&str]| {
            Ok(match call[0] {
                "get-property" => json!({"type": "o", "data": format!("{ROOT}/drives/X")}),
                _ => {
                    assert_eq!(call[2], format!("{ROOT}/drives/X"));
                    json!({"data": [{
                        "percent_used": {"type": "y", "data": 3},
                        "total_data_written": {"type": "t", "data": 63_146_442_752_000_u64},
                    }]})
                }
            })
        };
        let wear = read("nvme0n1", &ask).expect("wear");
        assert_eq!((wear.percent_used, wear.written), (3, 63_146_442_752_000));
    }

    #[test]
    fn a_disk_that_says_nothing_is_unknown_with_a_reason_never_zero() {
        let silent = |_: &[&str]| Ok(json!({"data": format!("{ROOT}/drives/X")}));
        let why = read("nvme0n1", &silent).expect_err("no wear");
        assert!(why.reason.contains("does not report"), "{why:?}");
        let why = read("sda", &silent).expect_err("not NVMe");
        assert!(why.reason.contains("sda"), "{why:?}");
        let none = |_: &[&str]| Ok(json!({"data": "/"}));
        assert!(read("nvme0n1", &none).is_err());
    }

    #[test]
    fn a_service_that_is_off_names_the_command_that_starts_it() {
        let off = refused("Call failed: Destination does not exist\n");
        assert!(off.fix.expect("a command").contains("udisks2"));
        let other = refused("Call failed: Access denied");
        assert_eq!(other.fix, None);
        assert!(other.reason.contains("Access denied"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_helper_that_hangs_is_given_up_on_at_the_limit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp");
        let fake = dir.path().join("hangs");
        // Both end once the test's folder is gone, and one of them holds the pipe until then.
        let text = "#!/bin/sh\nhold() { n=0; while [ -e \"$1\" ] && [ $n -lt 600 ]; do \
                    sleep 0.1; n=$((n+1)); done; }\nhold \"$0\" &\nhold \"$0\"\n";
        std::fs::write(&fake, text).expect("write");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).expect("mode");
        let began = Instant::now();
        let end = began + Duration::from_millis(300);
        let why = ask(fake.to_str().expect("path"), &["call"], end).expect_err("no answer");
        assert!(why.reason.contains("did not answer within"), "{why:?}");
        assert!(
            began.elapsed() < Duration::from_secs(60),
            "it waited for the helper"
        );
    }
}
