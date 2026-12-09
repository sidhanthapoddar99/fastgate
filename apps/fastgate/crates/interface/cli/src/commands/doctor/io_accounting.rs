#[cfg(target_os = "linux")]
use fastgate_base::launch;
#[cfg(target_os = "linux")]
use fastgate_exec::isolation::systemd::scope;
use serde::Serialize;
#[cfg(target_os = "linux")]
use std::collections::BTreeSet;
use std::io;
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::process::Command;

#[cfg(target_os = "linux")]
use fastgate_exec::isolation::systemd::cgroup::ROOT as CGROUP;
#[cfg(target_os = "linux")]
const DROP_IN: &str = "60-fastgate-io-accounting.conf";

#[derive(Debug, Serialize)]
pub(super) struct Report {
    pub source: &'static str,
    pub reason: Option<String>,
    pub proposal: Option<Proposal>,
    pub applied: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct Proposal {
    path: String,
    content: String,
    reload: &'static str,
    takes_effect: &'static str,
}

impl Report {
    #[cfg(target_os = "linux")]
    pub(super) fn inspect() -> Self {
        let uid = rustix::process::getuid().as_raw();
        let unit = format!("user@{uid}.service");
        if scope::io_available() {
            return Self {
                source: "io.stat",
                reason: None,
                proposal: None,
                applied: false,
            };
        }
        let result = propose(&unit);
        let (proposal, reason) = match result {
            Ok(proposal) => (
                proposal,
                "the live user manager does not expose io".to_owned(),
            ),
            Err(why) => (None, why),
        };
        Self {
            source: "getrusage",
            reason: Some(reason),
            proposal,
            applied: false,
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn inspect() -> Self {
        Self {
            source: "unavailable",
            reason: Some("systemd I/O accounting is unavailable on this platform".into()),
            proposal: None,
            applied: false,
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn fix(
        &mut self,
        confirm: impl FnOnce(&str) -> io::Result<bool>,
        install: impl FnOnce(&Proposal) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some(proposal) = &self.proposal
            && confirm(&proposal.preview())?
        {
            install(proposal)?;
            self.applied = true;
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn fix(
        &mut self,
        _: impl FnOnce(&str) -> io::Result<bool>,
        _: impl FnOnce(&Proposal) -> io::Result<()>,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "systemd I/O accounting is unavailable on this platform",
        ))
    }
}

#[cfg(target_os = "linux")]
fn controllers(path: &Path) -> Result<BTreeSet<String>, String> {
    std::fs::read_to_string(path)
        .map_err(|error| format!("{}: {error}", path.display()))
        .and_then(|value| parse(&value))
}

#[cfg(target_os = "linux")]
fn parse(value: &str) -> Result<BTreeSet<String>, String> {
    let names: BTreeSet<_> = value.split_whitespace().map(str::to_owned).collect();
    if names.iter().all(|name| {
        name.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    }) {
        Ok(names)
    } else {
        Err("systemd returned an invalid controller name".into())
    }
}

#[cfg(target_os = "linux")]
fn propose(unit: &str) -> Result<Option<Proposal>, String> {
    let path = Path::new(CGROUP).join("cgroup.controllers");
    if !controllers(&path)?.contains("io") {
        return Err("the kernel's root cgroup does not provide io".into());
    }
    let out = launch::output(Command::new("systemctl").args([
        "show",
        "--property=DelegateControllers",
        "--value",
        "--",
        unit,
    ]))
    .map_err(|error| format!("systemctl: {error}"))?;
    if !out.status.success() {
        return Err(format!(
            "systemctl could not read the controllers of {unit}"
        ));
    }
    let configured = std::str::from_utf8(&out.stdout)
        .map_err(|_| "systemd did not return controller names as UTF-8")?;
    let names = parse(configured)?;
    if names.is_empty() {
        return Err(format!("systemd reported no controllers for {unit}"));
    }
    Ok(Proposal::from_controllers(unit, names))
}

impl Proposal {
    #[cfg(target_os = "linux")]
    fn from_controllers(unit: &str, mut names: BTreeSet<String>) -> Option<Self> {
        if !names.insert("io".to_owned()) {
            // A restart or an ancestor of the user manager may be all that needs attention.
            return None;
        }
        let names = names.into_iter().collect::<Vec<_>>().join(" ");
        Some(Self {
            path: format!("/etc/systemd/system/{unit}.d/{DROP_IN}"),
            content: format!("[Service]\nDelegate={names}\n"),
            reload: "sudo systemctl daemon-reload",
            takes_effect: "After the next clean start of the user manager.",
        })
    }

    pub(super) fn preview(&self) -> String {
        format!(
            "Create {} with these contents:\n{}\nRun {}. {}",
            self.path, self.content, self.reload, self.takes_effect
        )
    }

    #[cfg(target_os = "linux")]
    pub(super) fn install(&self) -> io::Result<()> {
        let code = scope::io_accounting::install(&self.path, &self.content)?;
        if code.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "systemd fix exited {code}; inspect {} and the system manager reload",
                self.path
            )))
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn install(&self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "systemd I/O accounting is unavailable on this platform",
        ))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_installer_refuses_an_instance_redirected_to_another_unit() {
        const EXERCISE: &str = r#"
import os
from pathlib import Path
import sys
scope = {"__name__": "installer_fixture"}
exec(sys.argv[1], scope)
root = Path(sys.argv[2])
root.chmod(0o700)
instance = "user@1000.service.d"
destination = scope["DROP_IN"]
content = "[Service]\nDelegate=cpu io memory pids\n"
other = root / "user@.service.d"
other.mkdir()
(root / instance).symlink_to(other, target_is_directory=True)
fd = os.open(root, scope["DIRECTORY"])
try:
    scope["install_at"](fd, instance, destination, content, os.getuid())
except OSError:
    pass
else:
    raise AssertionError("installer followed the redirected unit")
assert not list(other.iterdir())
(root / instance).unlink()
(root / instance).mkdir(mode=0o700)
original_mount = scope["mount_id"]
instance_inode = (root / instance).stat().st_ino
assert (root / instance).stat().st_dev == os.fstat(fd).st_dev
# A same-device bind can preserve device, inode, ownership and mode. Only its mount ID differs.
scope["mount_id"] = lambda candidate: (
    original_mount(candidate) + 1 if os.fstat(candidate).st_ino == instance_inode
    else original_mount(candidate)
)
scope["install"] = lambda _path, data: scope["install_at"](fd, instance, destination, data, os.getuid())
from unittest.mock import patch
with patch.object(os, "execv") as reload:
    try:
        scope["install_and_reload"]("unused", content)
    except PermissionError as error:
        assert "crosses a mount" in str(error)
    else:
        raise AssertionError("installer accepted a separate mount")
    reload.assert_not_called()
assert not list((root / instance).iterdir())
scope["mount_id"] = original_mount
scope["install_at"](fd, instance, destination, content, os.getuid())
path = root / instance / destination
assert path.read_text() == content
try:
    scope["install_at"](fd, instance, destination, "replacement", os.getuid())
except FileExistsError:
    pass
else:
    raise AssertionError("installer replaced the existing drop-in")
assert list((root / instance).iterdir()) == [path]
assert path.read_text() == content
os.close(fd)
"#;
        let base = tempfile::tempdir().expect("fixture");
        let output = launch::output(
            Command::new("/usr/bin/python3")
                .args(["-I", "-S", "-c", EXERCISE, scope::io_accounting::INSTALLER])
                .arg(base.path()),
        )
        .expect("unprivileged installer fixture");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn the_proposal_preserves_controllers_and_requires_a_yes() {
        let proposal =
            Proposal::from_controllers("user@1000.service", parse("cpu memory pids").unwrap())
                .expect("proposal");
        assert_eq!(proposal.content, "[Service]\nDelegate=cpu io memory pids\n");
        assert_eq!(
            proposal.path,
            "/etc/systemd/system/user@1000.service.d/60-fastgate-io-accounting.conf"
        );
        let mut report = Report {
            source: "getrusage",
            reason: None,
            proposal: Some(proposal),
            applied: false,
        };
        let writes = Cell::new(0);
        let install = |_: &Proposal| {
            writes.set(writes.get() + 1);
            Ok(())
        };
        report.fix(|_| Ok(false), install).expect("decline");
        assert_eq!(writes.get(), 0);
        assert!(!report.applied);
        report.fix(|_| Ok(true), install).expect("accept");
        assert_eq!(writes.get(), 1);
        assert!(report.applied);
        assert!(
            Proposal::from_controllers("user@1000.service", parse("io memory").unwrap()).is_none()
        );
    }
}
