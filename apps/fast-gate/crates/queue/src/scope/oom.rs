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
    pub(crate) local_oom: u64,
    pub(crate) local_max: u64,
    pub(crate) max: u64,
    pub(crate) cpu_usec: Option<u64>,
}

#[derive(Debug)]
pub(crate) enum LauncherOom {
    Kernel(u64),
    Scope,
}

impl Slice {
    pub(crate) fn final_memory(
        &self,
        owner: &SliceOwnership,
        pin: &OwnedFd,
    ) -> Result<SliceMemory, String> {
        self.final_memory_with_check(owner, pin, super::memory_events::require_hierarchical)
    }

    fn final_memory_with_check(
        &self,
        owner: &SliceOwnership,
        pin: &OwnedFd,
        verify_mount: impl FnOnce(&OwnedFd, &Path) -> Result<(), String>,
    ) -> Result<SliceMemory, String> {
        let cpu_usec = machine::usage_from_pin(pin).and_then(|usage| usage.cpu_usec);
        let events = self.read_events(pin, "memory.events")?;
        let local = self.read_events(pin, "memory.events.local")?;
        verify_mount(pin, &self.dir)?;
        let kills = memory_kills(&events)?;
        let local_oom = event_count(&local, "memory.events.local", "oom")?;
        let local_max = event_count(&local, "memory.events.local", "max")?;
        // The launcher has its own MemoryMax. Its hits propagate to the slice's
        // hierarchical counter even when the slice's own local counter stays zero.
        let max = event_count(&events, "memory.events", "max")?.max(local_max);
        // The pin was bound to this activation before sampling. Seeing the same invocation
        // and inode after the read rules out a restart that retained the inode.
        let shown = properties(&self.name, &["ControlGroupId", "InvocationID"])?;
        if !self.sample_owner_matches(owner, &shown)? {
            return Err(self.memory_owner_changed());
        }
        Ok(SliceMemory {
            owner: owner.clone(),
            kills,
            local_oom,
            local_max,
            max,
            cpu_usec,
        })
    }

    pub(crate) fn launcher_oom(
        &self,
        owner: &SliceOwnership,
        pin: &OwnedFd,
        scope_invocation: Option<&str>,
    ) -> Result<Option<LauncherOom>, String> {
        let kills = self.read_memory_kills(pin).ok().filter(|kills| *kills > 0);
        let shown = properties(&self.name, &["ControlGroupId", "InvocationID"]);
        let owned = match shown {
            Ok(shown) => self.sample_owner_matches(owner, &shown)?,
            Err(_) => false,
        };
        let scope = match scope_invocation {
            Some(invocation) => scope_oom_evidence(&self.scope, invocation)?,
            None => false,
        };
        if scope {
            return Ok(Some(LauncherOom::Scope));
        }
        Ok(kills.filter(|_| owned).map(LauncherOom::Kernel))
    }

    fn read_memory_kills(&self, pin: &OwnedFd) -> Result<u64, String> {
        memory_kills(&self.read_events(pin, "memory.events")?)
    }

    fn read_events(&self, pin: &OwnedFd, file: &'static str) -> Result<String, String> {
        let pin = pin.try_clone().map_err(|e| e.to_string())?;
        let path = self.dir.join(file);
        crate::bounded_io::with_deadline(move || {
            crate::bounded_io::retirement_file(&pin, file)?
                .ok_or_else(|| io::Error::other("the original cgroup was removed"))
        })
        .map_err(|e| {
            format!(
                "{} could not be read from the owned cgroup: {e}",
                path.display()
            )
        })
    }

    // An unavailable source supplies no proof. An affirmative identity conflict invalidates
    // recovery even if the other source appears to report an OOM.
    fn sample_owner_matches(&self, owner: &SliceOwnership, shown: &str) -> Result<bool, String> {
        let SliceOwnership::Owned {
            inode, invocation, ..
        } = owner
        else {
            return Err("no verified slice owner for the memory counters".into());
        };
        let observed = property(shown, "InvocationID").filter(|id| valid_invocation(id));
        let manager_inode = property(shown, "ControlGroupId")
            .and_then(|id| id.parse::<u64>().ok())
            .filter(|id| *id != 0);
        if observed.is_some_and(|id| id != invocation)
            || manager_inode.is_some_and(|id| id != *inode)
        {
            return Err(self.memory_owner_changed());
        }
        Ok(observed.is_some() && manager_inode.is_some())
    }

    fn memory_owner_changed(&self) -> String {
        format!(
            "the original invocation no longer owns the memory counters for {}",
            self.name
        )
    }
}

/// After the launcher died, an unreadable, absent or unidentified scope proves nothing. Another
/// activation under this run's unit name contradicts the identity the launcher recorded.
///
/// This path only reads. A reset addressed by unit name could reach a successor that took the
/// name after the read and erase that successor's own OOM result. A failed scope left here keeps
/// a name no later launch reuses, because each launch's unit name is unique.
fn scope_oom_evidence(unit: &str, expected: &str) -> Result<bool, String> {
    match scope_record(unit, expected) {
        Ok(record) => recorded_oom(unit, record),
        Err(_) => Ok(false),
    }
}

/// Judges an already-read scope record. It takes no manager handle, so judging a failed scope
/// cannot change what systemd keeps for it.
fn recorded_oom(unit: &str, record: ScopeRecord) -> Result<bool, String> {
    match record {
        ScopeRecord::Gone | ScopeRecord::Unidentified => Ok(false),
        ScopeRecord::Other => Err(not_this_scope(unit)),
        ScopeRecord::Ours { result, .. } => Ok(result.as_deref() == Some("oom-kill")),
    }
}

fn event_count(text: &str, file: &str, key: &str) -> Result<u64, String> {
    machine::parse::keyed(text, key).ok_or_else(|| format!("{file} has no readable {key} counter"))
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
    pub(crate) fn invocation(&self) -> Option<&str> {
        self.scope
            .as_ref()
            .map(|(_, invocation)| invocation.as_str())
    }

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
            scope_killed(unit, invocation)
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
    let policy = crate::bounded_io::with_deadline(move || {
        crate::bounded_io::retirement_file(&pin, "memory.oom.group")
    })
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

/// What systemd retains for a scope unit, judged against this run's activation.
enum ScopeRecord {
    Gone,
    Unidentified,
    Other,
    Ours {
        result: Option<String>,
        failed: bool,
    },
}

fn scope_record(unit: &str, expected: &str) -> Result<ScopeRecord, String> {
    let names = ["LoadState", "ActiveState", "Result", "InvocationID"];
    let shown = properties(unit, &names)?;
    if property(&shown, "LoadState") == Some("not-found") {
        return Ok(ScopeRecord::Gone);
    }
    let record = match property(&shown, "InvocationID").filter(|id| valid_invocation(id)) {
        None => ScopeRecord::Unidentified,
        Some(id) if id != expected => ScopeRecord::Other,
        Some(_) => ScopeRecord::Ours {
            result: property(&shown, "Result")
                .filter(|result| !result.is_empty())
                .map(str::to_owned),
            failed: property(&shown, "ActiveState") == Some("failed"),
        },
    };
    Ok(record)
}

fn scope_killed(unit: &str, expected: &str) -> Result<bool, String> {
    match scope_record(unit, expected)? {
        // Default CollectMode keeps failed units. The held inode still supplies the oomd marks.
        ScopeRecord::Gone => Ok(false),
        ScopeRecord::Unidentified | ScopeRecord::Other => Err(not_this_scope(unit)),
        ScopeRecord::Ours { result, failed } => {
            let result = result.ok_or_else(|| format!("{unit} has no readable systemd result"))?;
            if failed {
                // The name belongs to this run. Retire only our own failed unit after reading its
                // result.
                reset_failed(unit)?;
            }
            Ok(result == "oom-kill")
        }
    }
}

fn reset_failed(unit: &str) -> Result<(), String> {
    if quiet(user_command("systemctl").args(["--user", "reset-failed", "--", unit])) {
        Ok(())
    } else {
        Err(format!("systemd did not reset the failed unit {unit}"))
    }
}

fn not_this_scope(unit: &str) -> String {
    format!("systemd no longer identifies {unit} as this run's scope")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_only_remount_invalidates_terminal_counters() {
        const AT_START: &[u8] = b"12 1 0:32 / /cg rw - cgroup2 cgroup2 rw\n";
        const AT_END: &[u8] = b"12 1 0:32 / /cg rw - cgroup2 cgroup2 rw,memory_localevents\n";
        super::super::memory_events::check_mount(12, AT_START).expect("guarded start");

        let dir = tempfile::tempdir().expect("fixture cgroup");
        for (file, text) in [
            ("memory.current", "0\n"),
            ("memory.stat", "inactive_file 0\n"),
            ("memory.peak", "0\n"),
            ("cpu.stat", "usage_usec 0\n"),
        ] {
            std::fs::write(dir.path().join(file), text).expect("complete usage counters");
        }
        for file in ["memory.events", "memory.events.local"] {
            std::fs::write(dir.path().join(file), "max 0\noom 0\noom_kill 0\n")
                .expect("quiet slice after the remount");
        }
        let pin = OwnedFd::from(std::fs::File::open(dir.path()).expect("pin the slice"));
        let run = crate::model::RunId::new("remount").expect("run");
        let slice = Slice::for_run(&run).at_fixture_dir(dir.path().to_path_buf());
        let error = slice
            .final_memory_with_check(&SliceOwnership::Unverified, &pin, |_, _| {
                super::super::memory_events::check_mount(12, AT_END).map_err(|e| e.to_string())
            })
            .expect_err("zero counters cannot certify a local-only mount");
        assert!(error.contains("memory_localevents"), "{error}");
    }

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
    fn a_dead_launchers_scope_record_is_judged_without_touching_the_unit() {
        let unit = "fixture.scope";
        let ours = |result: Option<&str>, failed| ScopeRecord::Ours {
            result: result.map(str::to_owned),
            failed,
        };
        assert_eq!(recorded_oom(unit, ours(Some("oom-kill"), true)), Ok(true));
        assert_eq!(recorded_oom(unit, ours(Some("oom-kill"), false)), Ok(true));
        assert_eq!(recorded_oom(unit, ours(Some("exit-code"), true)), Ok(false));
        assert_eq!(recorded_oom(unit, ours(None, true)), Ok(false));
        assert_eq!(recorded_oom(unit, ScopeRecord::Gone), Ok(false));
        assert_eq!(recorded_oom(unit, ScopeRecord::Unidentified), Ok(false));
        assert!(recorded_oom(unit, ScopeRecord::Other).is_err());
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
