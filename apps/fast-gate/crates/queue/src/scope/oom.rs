//! Collect the kill evidence while a run still owns the units that can receive it.

use super::ownership::{property, valid_invocation};
use super::{client, quiet, read_memory_limit, user_command};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, fgetxattr, open};
use rustix::io::Errno;
use std::path::{Path, PathBuf};

pub(crate) fn memory_kills(dir: &Path) -> Result<u64, String> {
    let file = dir.join("memory.events");
    let text = crate::bounded_io::text(&file)
        .map_err(|e| format!("{} could not be read: {e}", file.display()))?;
    let count = |key: &str| crate::machine::parse::keyed(&text, key);
    let killed =
        count("oom_kill").ok_or_else(|| format!("{} has no oom_kill counter", file.display()))?;
    // Older kernels supplied only oom_kill. A fresh lease cgroup starts at zero.
    let grouped = match count("oom_group_kill") {
        Some(n) => n,
        None if text.lines().any(|line| line.starts_with("oom_group_kill ")) => {
            return Err(format!(
                "{} has an unreadable oom_group_kill counter",
                file.display()
            ));
        }
        None => 0,
    };
    Ok(killed.max(grouped))
}

/// Keeps the cgroup inode readable even if systemd collects a successful unit.
pub struct HeldUnit {
    dir: PathBuf,
    fd: OwnedFd,
    scope: Option<(String, String)>,
}

impl HeldUnit {
    /// Pin an owned cgroup while the command is still gated. Scope group-kill policy is checked
    /// here, once, from the bit set by systemd's OOMPolicy property.
    pub fn hold(dir: &Path) -> Result<Self, String> {
        Self::hold_until(dir, None)
    }

    pub fn hold_until(dir: &Path, deadline: Option<std::time::Instant>) -> Result<Self, String> {
        crate::bounded_io::within(deadline, || Self::pin(dir))
    }

    fn pin(dir: &Path) -> Result<Self, String> {
        let unit = dir
            .file_name()
            .and_then(|u| u.to_str())
            .ok_or("invalid systemd unit name")?;
        let fd = open(
            dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| format!("could not pin {} for memory evidence: {e}", dir.display()))?;
        let scope = if unit.ends_with(".scope") {
            if read_memory_limit(dir, "memory.oom.group")? != 1 {
                return Err(format!("{unit} did not apply OOMPolicy=kill"));
            }
            let shown = properties(unit, &["ControlGroup", "InvocationID"])?;
            let invocation = property(&shown, "InvocationID")
                .filter(|id| valid_invocation(id))
                .ok_or_else(|| format!("{unit} has no verified invocation"))?;
            if property(&shown, "ControlGroup")
                .map(crate::machine::cgroup_dir)
                .as_deref()
                != Some(dir)
            {
                return Err(format!("systemd reported a different cgroup for {unit}"));
            }
            Some((unit.to_owned(), invocation.to_owned()))
        } else {
            None
        };
        Ok(Self {
            dir: dir.to_owned(),
            fd,
            scope,
        })
    }

    /// Either oomd mark, or a retained oom-kill result, proves the unit must not pass.
    pub fn killed(&self) -> Result<bool, String> {
        let result = self.scope.as_ref().map_or(Ok(false), |(unit, invocation)| {
            scope_killed(unit, "InvocationID", invocation)
        });
        let attempted = self.marked("user.oomd_ooms");
        let killed = self.marked("user.oomd_kill");
        if result == Ok(true) || attempted == Ok(true) || killed == Ok(true) {
            return Ok(true);
        }
        Ok(result? || attempted? || killed?)
    }

    fn marked(&self, name: &str) -> Result<bool, String> {
        let mut buf = [0u8; 32];
        let invalid = |why: &str| format!("{} {name} could not be read: {why}", self.dir.display());
        match fgetxattr(&self.fd, name, &mut buf[..]) {
            Ok(n) => std::str::from_utf8(&buf[..n])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .map(|n| n > 0)
                .ok_or_else(|| invalid("invalid counter")),
            Err(Errno::NODATA) => Ok(false),
            Err(e) => Err(invalid(&e.to_string())),
        }
    }
}

pub(super) fn properties(unit: &str, names: &[&str]) -> Result<String, String> {
    let mut cmd = user_command("systemctl");
    cmd.args(["--user", "show"]);
    for name in names {
        cmd.args(["-p", name]);
    }
    cmd.args(["--", unit]);
    let (status, stdout) = client::run(&mut cmd, true, client::TIMEOUT)
        .map_err(|e| format!("systemctl for {unit}: {e}"))?;
    let text = String::from_utf8(stdout).map_err(|e| format!("systemctl for {unit}: {e}"))?;
    if !status.success() && !text.lines().any(|l| l == "LoadState=not-found") {
        return Err(format!("cannot read {unit} from systemd: {status}"));
    }
    Ok(text)
}

pub(super) fn verify_monitor(unit: &str) -> Result<(), String> {
    let output = properties(
        unit,
        &["ManagedOOMMemoryPressure", "ManagedOOMMemoryPressureLimit"],
    )?;
    let pressure = output.lines().any(|l| l == "ManagedOOMMemoryPressure=kill");
    let scale = u64::from(u32::MAX);
    let limit = output
        .lines()
        .find_map(|l| l.strip_prefix("ManagedOOMMemoryPressureLimit="))
        .and_then(|s| s.parse::<u32>().ok())
        .map(|n| (u64::from(n) * 10_000 + scale / 2) / scale);
    if !pressure || limit != Some(4_000) {
        return Err(format!(
            "{unit} did not apply ManagedOOMMemoryPressure=kill at 40%"
        ));
    }
    Ok(())
}

pub(crate) fn scope_killed_for_launch(unit: &str, ack: &str) -> Result<bool, String> {
    scope_killed(unit, "Description", &super::description(ack))
}

fn scope_killed(unit: &str, identity: &str, expected: &str) -> Result<bool, String> {
    let output = properties(unit, &["LoadState", "ActiveState", "Result", identity])?;
    if output.lines().any(|l| l == "LoadState=not-found") {
        // Default CollectMode keeps failed units. The held inode still supplies the oomd marks.
        return Ok(false);
    }
    if property(&output, identity) != Some(expected) {
        return Err(format!(
            "systemd no longer identifies {unit} as this run's scope"
        ));
    }
    let result = output
        .lines()
        .find_map(|l| l.strip_prefix("Result="))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{unit} has no readable systemd result"))?;
    if output.lines().any(|l| l == "ActiveState=failed") {
        // The name belongs to this run. Retire only our own failed unit after reading its result.
        if !quiet(user_command("systemctl").args(["--user", "reset-failed", "--", unit])) {
            return Err(format!("systemd did not reset the failed unit {unit}"));
        }
    }
    Ok(result == "oom-kill")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hierarchical_kernel_kills_and_group_kills_are_both_evidence() {
        let dir = tempfile::tempdir().expect("fixture");
        let file = dir.path().join("memory.events");
        for (reading, expected) in [
            ("oom_kill 0\noom_group_kill 1\n", Ok(1)),
            ("oom_kill 2\n", Ok(2)),
            ("oom_kill 0\noom_group_kill 0\n", Ok(0)),
        ] {
            std::fs::write(&file, reading).expect("fixture counters");
            assert_eq!(memory_kills(dir.path()), expected);
        }
        std::fs::write(file, "oom_kill 0\noom_group_kill unknown\n").expect("invalid counter");
        assert!(memory_kills(dir.path()).is_err());
    }

    #[test]
    fn an_oomd_mark_on_the_pinned_inode_survives_unlink() {
        let dir = tempfile::tempdir_in("/dev/shm").expect("fixture");
        let path = dir.path().join("owned.slice");
        std::fs::create_dir(&path).expect("fixture slice");
        let unit = HeldUnit::hold(&path).expect("hold scope evidence");
        assert_eq!(unit.killed(), Ok(false));
        rustix::fs::setxattr(
            &path,
            "user.oomd_ooms",
            b"1",
            rustix::fs::XattrFlags::empty(),
        )
        .expect("record a fixture mark");
        std::fs::remove_dir(&path).expect("collect the fixture path");
        assert_eq!(unit.killed(), Ok(true));
    }
}
