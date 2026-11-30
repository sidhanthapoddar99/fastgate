//! Collect the kill evidence while a run still owns the units that can receive it.

use super::{Slice, SliceOwnership, client, quiet, user_command};
use crate::machine;
use fast_gate_process::cgroup;
use fast_gate_process::client::{property, valid_invocation};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, fgetxattr, open};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Counters verified by the launcher before it leaves the otherwise empty slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SliceMemory {
    pub(crate) owner: SliceOwnership,
    pub(crate) kills: u64,
    pub(crate) cpu_usec: Option<u64>,
}

impl Slice {
    pub(crate) fn final_memory(
        &self,
        owner: &SliceOwnership,
        pin: &OwnedFd,
    ) -> Result<SliceMemory, String> {
        let cpu_usec = machine::usage_from_pin(pin).and_then(|usage| usage.cpu_usec);
        let pin = pin.try_clone().map_err(|e| e.to_string())?;
        let path = self.dir.join("memory.events");
        let events = crate::bounded_io::with_deadline(move || {
            cgroup::retirement_file(&pin, "memory.events")?
                .ok_or_else(|| io::Error::other("the original cgroup was removed"))
        })
        .map_err(|e| {
            format!(
                "{} could not be read from the owned cgroup: {e}",
                path.display()
            )
        })?;
        // The pin was bound to this activation before sampling. Seeing the same invocation
        // and inode after the read rules out a restart that retained the inode.
        self.verify_sample_owner(owner)?;
        Ok(SliceMemory {
            owner: owner.clone(),
            kills: memory_kills(&events).map_err(|e| format!("{} {e}", path.display()))?,
            cpu_usec,
        })
    }

    fn verify_sample_owner(&self, owner: &SliceOwnership) -> Result<(), String> {
        let SliceOwnership::Owned {
            inode, invocation, ..
        } = owner
        else {
            return Err("no verified slice owner for the memory counters".into());
        };
        let shown = properties(&self.name, &["ControlGroupId", "InvocationID"])?;
        let manager_inode = property(&shown, "ControlGroupId").and_then(|id| id.parse().ok());
        if property(&shown, "InvocationID") != Some(invocation) || manager_inode != Some(*inode) {
            return Err(format!(
                "the original invocation no longer owns the memory counters for {}",
                self.name
            ));
        }
        Ok(())
    }
}

fn memory_kills(text: &str) -> Result<u64, String> {
    let count = |key: &str| machine::parse::keyed(text, key);
    let killed = count("oom_kill").ok_or("has no oom_kill counter")?;
    // Older kernels supplied only oom_kill. A fresh lease cgroup starts at zero.
    let grouped = match count("oom_group_kill") {
        Some(n) => n,
        None if text.lines().any(|line| line.starts_with("oom_group_kill ")) => {
            return Err("has an unreadable oom_group_kill counter".into());
        }
        None => 0,
    };
    Ok(killed.max(grouped))
}

/// Keeps the cgroup inode readable even if systemd collects a successful unit.
pub struct HeldUnit {
    dir: PathBuf,
    fd: Arc<OwnedFd>,
    scope: Option<(String, String)>,
}

impl HeldUnit {
    pub(super) fn from_slice(dir: &Path, fd: OwnedFd) -> Self {
        Self {
            dir: dir.to_owned(),
            fd: Arc::new(fd),
            scope: None,
        }
    }

    pub(crate) fn final_memory(
        &self,
        slice: &Slice,
        owner: &SliceOwnership,
    ) -> Result<SliceMemory, String> {
        slice.final_memory(owner, &self.fd)
    }

    /// Pin an owned cgroup while the command is still gated. Scope group-kill policy is checked
    /// here, once, from the bit set by systemd's OOMPolicy property.
    pub fn hold(dir: &Path) -> Result<Self, String> {
        Self::hold_until(dir, None)
    }

    pub fn hold_until(dir: &Path, deadline: Option<Instant>) -> Result<Self, String> {
        Self::hold_while(dir, deadline, || Ok(false))?
            .ok_or_else(|| "the scope probe was cancelled".into())
    }

    pub(super) fn hold_while(
        dir: &Path,
        deadline: Option<Instant>,
        cancelled: impl Fn() -> Result<bool, String>,
    ) -> Result<Option<Self>, String> {
        crate::bounded_io::within(deadline, || {
            let end = client::deadline();
            crate::bounded_io::within(Some(end), || Self::pin(dir, end, cancelled))
        })
    }

    fn pin(
        dir: &Path,
        end: Instant,
        cancelled: impl Fn() -> Result<bool, String>,
    ) -> Result<Option<Self>, String> {
        let unit = dir
            .file_name()
            .and_then(|u| u.to_str())
            .ok_or("invalid systemd unit name")?;
        let path = dir.to_path_buf();
        let fd = crate::bounded_io::with_deadline(move || {
            open(
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(Into::into)
        })
        .map(Arc::new)
        .map_err(|e| format!("could not pin {} for memory evidence: {e}", dir.display()))?;
        let scope = if unit.ends_with(".scope") {
            let Some(invocation) = await_scope_invocation(unit, dir, &fd, end, cancelled)? else {
                return Ok(None);
            };
            Some((unit.to_owned(), invocation))
        } else {
            None
        };
        Ok(Some(Self {
            dir: dir.to_owned(),
            fd,
            scope,
        }))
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
        match fgetxattr(self.fd.as_ref(), name, &mut buf[..]) {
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

fn await_scope_invocation(
    unit: &str,
    dir: &Path,
    fd: &Arc<OwnedFd>,
    end: Instant,
    cancelled: impl Fn() -> Result<bool, String>,
) -> Result<Option<String>, String> {
    let pin = Arc::clone(fd);
    let policy =
        crate::bounded_io::with_deadline(move || cgroup::retirement_file(&pin, "memory.oom.group"))
            .map_err(|e| format!("could not read OOMPolicy for {unit}: {e}"))?;
    if !policy.is_some_and(|policy| policy.trim() == "1") {
        return Err(format!("{unit} did not apply OOMPolicy=kill"));
    }
    loop {
        if cancelled()? {
            return Ok(None);
        }
        if Instant::now() >= end {
            return Err(format!(
                "{unit} has no verified invocation before the startup deadline"
            ));
        }
        let shown = properties(unit, &["ControlGroup", "ControlGroupId", "InvocationID"])?;
        if let Some(invocation) = scope_identity(unit, dir, fd, &shown)? {
            return Ok((!cancelled()?).then_some(invocation));
        }
        let remaining = end.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

/// A pending reply carries no identity. Any identity it supplies must match the held inode.
fn scope_identity(
    unit: &str,
    dir: &Path,
    fd: &Arc<OwnedFd>,
    shown: &str,
) -> Result<Option<String>, String> {
    let group = property(shown, "ControlGroup").filter(|name| !name.is_empty());
    if group.is_some_and(|name| crate::machine::cgroup_dir(name) != dir) {
        return Err(format!("systemd reported a different cgroup for {unit}"));
    }
    let id = property(shown, "ControlGroupId").filter(|id| !id.is_empty() && *id != "0");
    let pin = Arc::clone(fd);
    let manager_id = id.map(str::to_owned);
    crate::bounded_io::with_deadline(move || match manager_id {
        Some(id) => cgroup::verify_id(&pin, Some(&id))
            .map(drop)
            .map_err(io::Error::other),
        None if rustix::fs::fstat(pin.as_ref())?.st_nlink == 0 => {
            Err(io::Error::other("the pinned scope has gone"))
        }
        None => Ok(()),
    })
    .map_err(|e| format!("could not verify {unit}'s cgroup: {e}"))?;
    Ok(property(shown, "InvocationID")
        .filter(|invocation| group.is_some() && id.is_some() && valid_invocation(invocation))
        .map(str::to_owned))
}

pub(super) fn properties(unit: &str, names: &[&str]) -> Result<String, String> {
    fast_gate_process::client::properties(
        &mut user_command("systemctl"),
        unit,
        names,
        client::deadline(),
    )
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
        for (reading, expected) in [
            ("oom_kill 0\noom_group_kill 1\n", Ok(1)),
            ("oom_kill 2\n", Ok(2)),
            ("oom_kill 0\noom_group_kill 0\n", Ok(0)),
        ] {
            assert_eq!(memory_kills(reading), expected);
        }
        assert!(memory_kills("oom_kill 0\noom_group_kill unknown\n").is_err());
    }

    #[test]
    fn a_scope_reply_must_identify_the_pinned_inode_even_while_waiting() {
        let root = tempfile::tempdir().expect("fixture");
        let fd = Arc::new(OwnedFd::from(
            std::fs::File::open(root.path()).expect("pin"),
        ));
        let ino = rustix::fs::fstat(fd.as_ref()).expect("stat").st_ino;
        let unit = "fixture.scope";
        let dir = crate::machine::cgroup_dir("/fixture.scope");
        let shown = |ino, invocation| {
            format!(
                "ControlGroup=/fixture.scope\nControlGroupId={ino}\nInvocationID={invocation}\n"
            )
        };
        let invocation = "0123456789abcdef0123456789abcdef";
        assert_eq!(scope_identity(unit, &dir, &fd, &shown(ino, "")), Ok(None));
        assert!(scope_identity(unit, &dir, &fd, &shown(ino + 1, "")).is_err());
        assert_eq!(
            scope_identity(unit, &dir, &fd, &shown(ino, invocation)),
            Ok(Some(invocation.to_owned()))
        );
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
