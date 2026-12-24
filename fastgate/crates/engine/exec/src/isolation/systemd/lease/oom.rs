//! Collect the kill evidence while a run still owns the units that can receive it.

use super::{Slice, SliceOwnership, client};

use crate::isolation::systemd::cgroup;
use crate::isolation::systemd::client::{property, valid_invocation};
use crate::isolation::systemd::scope_kills::{self, ScopeKills, oomd_marked};
use fastgate_base::kernel_files;
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, openat};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod counted;
mod final_evidence;

use counted::{or_counted, unaccounted_kills};

pub use crate::isolation::outcome::{CapHits, LauncherOom, SliceMemory};

#[derive(Debug)]
pub struct FailedScope(String);

impl FailedScope {
    pub fn reset(self) {
        // Collection is best effort. The verdict and cgroup retirement have their own evidence.
        let _ =
            crate::isolation::systemd::scope::reset_failed_invocation(&self.0, client::deadline());
    }
}

impl Slice {
    pub fn final_memory(
        &self,
        owner: &SliceOwnership,
        pin: &OwnedFd,
        baseline: Option<CapBaseline>,
    ) -> Result<SliceMemory, String> {
        let cpu_usec = crate::isolation::systemd::cgroup::usage::from_pin(pin)
            .and_then(|usage| usage.cpu_usec);
        let CapEvents {
            max,
            oom,
            kills,
            cap_at_peak,
        } = local_cap_events(pin, &self.dir, baseline)?;
        let kernel_memory_peak = read_kernel_peak(pin);
        // The pin was bound to this activation before sampling. Seeing the same invocation
        // and inode after the read rules out a restart that retained the inode.
        let shown = properties(&self.name, &["ControlGroupId", "InvocationID"])?;
        if !self.sample_owner_matches(owner, &shown)? {
            return Err(self.memory_owner_changed());
        }
        Ok(SliceMemory {
            owner: owner.clone(),
            kills,
            local_oom: oom,
            local_max: max,
            max,
            cpu_usec,
            kernel_memory_peak,
            cap_at_peak,
        })
    }

    pub fn settled_peak(&self, owner: &SliceOwnership, pin: &OwnedFd) -> Option<u64> {
        use fastgate_base::bounded_io::{remaining, within_cutoff};
        use fastgate_base::deadline::MonotonicDeadline;
        const WINDOW: Duration = Duration::from_millis(100);
        // A missing terminal peak is advisory. Leave the retirement proof its own time.
        if remaining(2 * WINDOW) < 2 * WINDOW {
            return None;
        }
        let peak = read_kernel_peak(pin)?;
        let shown = within_cutoff(MonotonicDeadline::after(WINDOW), || {
            properties(&self.name, &["ControlGroupId", "InvocationID"])
        })
        .ok()?;
        self.sample_owner_matches(owner, &shown)
            .ok()?
            .then_some(peak)
    }

    /// Why a launcher that died before its final evidence lost its units, read through the pin of
    /// its slice and, when the caller pinned it while it lived, of its scope.
    pub fn launcher_oom(
        &self,
        owner: &SliceOwnership,
        pin: &OwnedFd,
        scope_invocation: Option<&str>,
        launcher: Option<&OwnedFd>,
    ) -> Result<(Option<LauncherOom>, Option<FailedScope>), String> {
        let oom = local_cap_events(pin, &self.dir, None)
            .ok()
            .map(|events| events.oom)
            .filter(|oom| *oom > 0);
        let shown = properties(&self.name, &["ControlGroupId", "InvocationID"]);
        let owned = match shown {
            Ok(shown) => self.sample_owner_matches(owner, &shown)?,
            Err(_) => false,
        };
        let (scope, failed) = scope_invocation.map_or((Ok(false), None), |invocation| {
            scope_oom_evidence(&self.scope, invocation)
        });
        let slice_cap = oom.filter(|_| owned);
        // A verified slice cap already names the limit. The counts and marks stand in only for
        // the scope result that `OOMPolicy=continue` no longer leaves.
        let scope = if slice_cap.is_some() {
            scope
        } else {
            let scope = or_counted(scope, || {
                if !owned {
                    return Ok(false);
                }
                unaccounted_kills(pin, &self.scope).map(|kills| kills > 0)
            });
            or_marked(scope, launcher, &self.dir.join(&self.scope))
        };
        Ok((launcher_oom_cause(slice_cap, scope)?, failed))
    }

    /// Pins the launcher's scope through the pin of its slice, so its kills and oomd marks can
    /// still be read once it is gone, and proves the pin is that scope: the launcher, process
    /// `launcher`, is read inside it. The caller is the launcher's parent and has not reaped it,
    /// so the ID names no other process, and a live process is listed only in its own cgroup.
    /// `None` until that is proved, such as before the scope exists or after the launcher ended.
    pub fn pin_launcher_scope(&self, slice: &OwnedFd, launcher: u32) -> Option<OwnedFd> {
        let slice = slice.try_clone().ok()?;
        let scope = self.scope.clone();
        fastgate_base::bounded_io::with_deadline(move || {
            let fd = openat(
                &slice,
                scope,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let procs = fastgate_base::bounded_io::text_at(&fd, Path::new("cgroup.procs"))?;
            if procs.lines().any(|pid| pid.trim().parse() == Ok(launcher)) {
                Ok(fd)
            } else {
                Err(io::Error::other("the launcher is not in the scope"))
            }
        })
        .ok()
    }

    /// Has this process, the launcher's waiter, watch the launcher's scope through the pin
    /// [`Self::pin_launcher_scope`] proved, so the scope still ends whole on an OOM kill when the
    /// launcher, whose own watch runs inside the scope, is the process the kernel killed.
    pub fn watch_launcher_scope(&self, launcher: &OwnedFd) -> Result<(), String> {
        scope_kills::watch_pinned(&self.dir.join(&self.scope), launcher)
    }

    /// Whether a lost launcher's run already shows a process killed for memory, so the rest of
    /// its slice is stopped at once instead of given time to empty: a systemd-oomd mark or a
    /// kernel kill in the launcher's proved scope, which holds only this run's work, or, for a
    /// scope already collected or never pinned, an OOM at the slice's cap or a kill below the
    /// slice that no remaining child holds. It only reads, and a count that cannot be read shows
    /// none, so the full judgment after it is unchanged.
    pub fn launcher_lost_to_memory(&self, slice: &OwnedFd, launcher: Option<&OwnedFd>) -> bool {
        launcher.is_some_and(|launcher| self.scope_lost_to_memory(launcher))
            || local_cap_events(slice, &self.dir, None).is_ok_and(|events| events.oom > 0)
            || unaccounted_kills(slice, &self.scope).is_ok_and(|kills| kills > 0)
    }

    fn scope_lost_to_memory(&self, launcher: &OwnedFd) -> bool {
        let dir = self.dir.join(&self.scope);
        if oomd_marked(launcher, &dir) == Ok(true) {
            return true;
        }
        let Ok(pin) = launcher.try_clone() else {
            return false;
        };
        fastgate_base::bounded_io::with_deadline(move || scope_kills::kills_now(&pin))
            .is_ok_and(|kills| kills > 0)
    }

    // An unavailable source supplies no proof. An affirmative identity conflict invalidates
    // recovery even if the other source appears to report an OOM.
    pub(super) fn sample_owner_matches(
        &self,
        owner: &SliceOwnership,
        shown: &str,
    ) -> Result<bool, String> {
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

/// systemd-oomd kills a whole scope and marks it, but the kernel counts no OOM kill for it and,
/// under `OOMPolicy=continue`, systemd records no failed result. The marks stay readable through a
/// pin taken while the scope lived. That pin was proved to be this run's launcher scope while the
/// launcher lived in it, so a mark on it is this run's kill whatever systemd now reports for the
/// scope's name: a mark stands even over an identity conflict, which concerns the unit that holds
/// the name now, not the inode the pin holds.
fn or_marked(
    judged: Result<bool, String>,
    launcher: Option<&OwnedFd>,
    dir: &Path,
) -> Result<bool, String> {
    let Some(fd) = launcher.filter(|_| judged != Ok(true)) else {
        return judged;
    };
    match oomd_marked(fd, dir) {
        Ok(true) => Ok(true),
        marks => judged.and(marks),
    }
}

fn launcher_oom_cause(
    verified_slice_oom: Option<u64>,
    scope_oom: Result<bool, String>,
) -> Result<Option<LauncherOom>, String> {
    // An identity conflict still invalidates recovery. When both observations are valid,
    // the slice counter identifies the limit the user can adjust.
    let scope_kill = scope_oom?;
    Ok(verified_slice_oom
        .map(LauncherOom::SliceCap)
        .or(scope_kill.then_some(LauncherOom::Scope)))
}

/// After the launcher died, an unreadable, absent or unidentified scope proves nothing. Another
/// activation under this run's unit name contradicts the identity the launcher recorded.
fn scope_oom_evidence(unit: &str, expected: &str) -> (Result<bool, String>, Option<FailedScope>) {
    match scope_record(unit, expected) {
        Ok((record, failed)) => (recorded_oom(unit, record), failed),
        Err(_) => (Ok(false), None),
    }
}

/// Judges an already-read scope record. It takes no manager handle, so judging a failed scope
/// cannot change what systemd keeps for it.
fn recorded_oom(unit: &str, record: ScopeRecord) -> Result<bool, String> {
    match record {
        ScopeRecord::Gone | ScopeRecord::Unidentified => Ok(false),
        ScopeRecord::Other => Err(not_this_scope(unit)),
        ScopeRecord::Ours(result) => Ok(result.as_deref() == Some("oom-kill")),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CapEvents {
    max: u64,
    oom: u64,
    kills: u64,
    cap_at_peak: Option<u64>,
}

#[derive(Clone, Copy)]
pub struct CapBaseline {
    max: u64,
    limit: u64,
}

fn counter(pin: &OwnedFd, file: &str) -> Option<u64> {
    let text = fastgate_base::bounded_io::text_at(pin, Path::new(file)).ok()?;
    kernel_files::count(&text)
}

fn read_kernel_peak(pin: &OwnedFd) -> Option<u64> {
    read_cap_advice(pin, |pin| {
        counter(pin, "memory.peak").filter(|peak| *peak > 0)
    })
}

fn cap_and_peak(pin: &OwnedFd) -> Option<(u64, u64)> {
    Some((
        counter(pin, "memory.max").filter(|n| *n > 0)?,
        counter(pin, "memory.peak")?,
    ))
}

fn read_cap_advice<T: Send + 'static>(
    pin: &OwnedFd,
    read: impl FnOnce(&OwnedFd) -> Option<T> + Send + 'static,
) -> Option<T> {
    // Advisory sampling must leave the existing launch or settlement checks their budget.
    const WINDOW: Duration = Duration::from_millis(50);
    use fastgate_base::bounded_io::{call_cutoff, read_before};
    use fastgate_base::deadline::MonotonicDeadline;
    if call_cutoff().is_some_and(|cutoff| cutoff.remaining() <= 2 * WINDOW) {
        return None;
    }
    let pin = pin.try_clone().ok()?;
    read_before(MonotonicDeadline::after(WINDOW)?, move || Ok(read(&pin)))
        .ok()
        .flatten()
}

/// The cap counts of the slice at `dir`, read through a pin of its own as the launcher reads them.
/// A process inside the slice reads its own run's slice, which cannot be replaced while it lives.
pub fn slice_cap_hits(dir: &Path) -> Result<CapHits, String> {
    let path = dir.to_path_buf();
    let pin = fastgate_base::bounded_io::with_deadline(move || Ok(cgroup::open_dir(&path)?))
        .map_err(|e| {
            format!(
                "could not open {} for its memory events: {e}",
                dir.display()
            )
        })?;
    let CapEvents {
        max, oom, kills, ..
    } = local_cap_events(&pin, dir, None)?;
    Ok(CapHits { max, oom, kills })
}

fn local_cap_events(
    pin: &OwnedFd,
    dir: &Path,
    baseline: Option<CapBaseline>,
) -> Result<CapEvents, String> {
    const FILE: &str = "memory.events.local";
    let read_pin = pin.try_clone().map_err(|e| e.to_string())?;
    let events = fastgate_base::bounded_io::with_deadline(move || {
        crate::isolation::systemd::cgroup::retirement_file_now(&read_pin, FILE)?
            .ok_or_else(|| io::Error::other("the original cgroup was removed"))
    })
    .map_err(|e| {
        format!(
            "{} could not be read from the owned cgroup: {e}",
            dir.join(FILE).display()
        )
    })?;
    let count = |key| {
        kernel_files::keyed(&events, key)
            .ok_or_else(|| format!("{} has no readable {key} counter", dir.join(FILE).display()))
    };
    let (max, oom, kills) = (count("max")?, count("oom")?, count("oom_kill")?);
    let cap_at_peak = baseline
        .filter(|before| max > before.max && oom == 0 && kills == 0)
        .and_then(|before| {
            read_cap_advice(pin, move |pin| {
                let (limit, peak) = cap_and_peak(pin)?;
                (limit == before.limit && peak >= limit).then_some(limit)
            })
        });
    Ok(CapEvents {
        max,
        oom,
        kills,
        cap_at_peak,
    })
}

/// Keeps the cgroup inode readable even if systemd collects a successful unit.
pub struct HeldUnit {
    dir: PathBuf,
    fd: Arc<OwnedFd>,
    scope: Option<(String, String)>,
    kills: Option<ScopeKills>,
}

impl HeldUnit {
    /// What the unit has written. A run whose writes are capped cannot go on without the answer, so
    /// the read has the patience of any fact and not the short window of an advisory sample.
    pub fn write_bytes(&self) -> io::Result<u64> {
        use fastgate_base::bounded_io::{text_at, with_deadline};
        let pin = Arc::clone(&self.fd);
        with_deadline(move || {
            let control = text_at(&*pin, Path::new("cgroup.subtree_control"))?;
            if !control.split_whitespace().any(|name| name == "io") {
                return Err(io::Error::other("its writes are not counted"));
            }
            let stats = text_at(&*pin, Path::new("io.stat"))?;
            crate::process::writes::cgroup_bytes(&stats)
                .ok_or_else(|| io::Error::other("io.stat could not be understood"))
        })
    }

    pub fn invocation(&self) -> Option<&str> {
        self.scope
            .as_ref()
            .map(|(_, invocation)| invocation.as_str())
    }

    pub(super) fn from_slice(dir: &Path, fd: OwnedFd) -> Self {
        Self {
            dir: dir.to_owned(),
            fd: Arc::new(fd),
            scope: None,
            kills: None,
        }
    }

    /// Take the baseline before spawning the gated worker. A peak that already reached the cap
    /// cannot tell whether this attempt reached it as well.
    pub fn cap_baseline(&self) -> Option<CapBaseline> {
        read_cap_advice(&self.fd, |pin| {
            let (limit, _) = cap_and_peak(pin).filter(|(limit, peak)| peak < limit)?;
            let events =
                fastgate_base::bounded_io::text_at(pin, Path::new("memory.events.local")).ok()?;
            let max = kernel_files::keyed(&events, "max")?;
            Some(CapBaseline { max, limit })
        })
    }

    /// Pin a target's cgroup below the lease's slice while the command is still gated. A target's
    /// scope also takes its OOM kill count, and its slice's for once it is collected.
    pub fn hold(dir: &Path) -> Result<Self, String> {
        Self::hold_until(dir, None)
    }

    pub fn hold_until(dir: &Path, deadline: Option<Instant>) -> Result<Self, String> {
        Self::held(dir, deadline, true, || Ok(false))?
            .ok_or_else(|| "the scope probe was cancelled".into())
    }

    /// Pin the launcher's own scope. Its slice also counts the run's targets, so only the scope's
    /// own count answers for it.
    pub(super) fn hold_while(
        dir: &Path,
        deadline: Option<Instant>,
        cancelled: impl Fn() -> Result<bool, String>,
    ) -> Result<Option<Self>, String> {
        Self::held(dir, deadline, false, cancelled)
    }

    fn held(
        dir: &Path,
        deadline: Option<Instant>,
        through_slice: bool,
        cancelled: impl Fn() -> Result<bool, String>,
    ) -> Result<Option<Self>, String> {
        fastgate_base::bounded_io::within(deadline, || {
            let end = client::deadline();
            fastgate_base::bounded_io::within(Some(end), || {
                Self::pin(dir, end, through_slice, cancelled)
            })
        })
    }

    fn pin(
        dir: &Path,
        end: Instant,
        through_slice: bool,
        cancelled: impl Fn() -> Result<bool, String>,
    ) -> Result<Option<Self>, String> {
        let unit = dir
            .file_name()
            .and_then(|u| u.to_str())
            .ok_or("invalid systemd unit name")?;
        let fd = Arc::new(scope_kills::pin(dir)?);
        let (scope, kills) = if unit.ends_with(".scope") {
            let kills = ScopeKills::hold(dir, Arc::clone(&fd), through_slice)?;
            let Some(invocation) = await_scope_invocation(unit, dir, &fd, end, cancelled)? else {
                return Ok(None);
            };
            (Some((unit.to_owned(), invocation)), Some(kills))
        } else {
            (None, None)
        };
        Ok(Some(Self {
            dir: dir.to_owned(),
            fd,
            scope,
            kills,
        }))
    }

    /// Either oomd mark, a retained oom-kill result, or a kernel OOM kill counted for a scope
    /// since it was held, proves the unit must not pass.
    pub fn killed(&self) -> Result<bool, String> {
        let (result, failed) = self.kill_evidence();
        if let Some(failed) = failed {
            failed.reset();
        }
        result
    }

    pub fn kill_evidence(&self) -> (Result<bool, String>, Option<FailedScope>) {
        let (recorded, failed) = self
            .scope
            .as_ref()
            .map_or((Ok(false), None), |(unit, invocation)| {
                scope_killed(unit, invocation)
            });
        let counted = || self.kills.as_ref().map_or(Ok(false), ScopeKills::killed);
        self.with_oomd_marks((or_counted(recorded, counted), failed))
    }

    /// A mark stands even over an identity conflict in the retained result. A scope's pin was
    /// matched to the `ControlGroupId` systemd gave for this activation when it was held, and a
    /// slice's pin is its verified owner's or has no retained result, so a mark on the pinned
    /// inode is this unit's kill whatever systemd now reports for the name.
    fn with_oomd_marks(
        &self,
        (result, failed): (Result<bool, String>, Option<FailedScope>),
    ) -> (Result<bool, String>, Option<FailedScope>) {
        let marked = oomd_marked(&self.fd, &self.dir);
        if result == Ok(true) || marked == Ok(true) {
            return (Ok(true), failed);
        }
        (result.and(marked), failed)
    }
}

fn await_scope_invocation(
    unit: &str,
    dir: &Path,
    fd: &Arc<OwnedFd>,
    end: Instant,
    cancelled: impl Fn() -> Result<bool, String>,
) -> Result<Option<String>, String> {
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
    if group.is_some_and(|name| crate::isolation::systemd::cgroup::dir(name) != dir) {
        return Err(format!("systemd reported a different cgroup for {unit}"));
    }
    let id = property(shown, "ControlGroupId").filter(|id| !id.is_empty() && *id != "0");
    let pin = Arc::clone(fd);
    let manager_id = id.map(str::to_owned);
    fastgate_base::bounded_io::with_deadline(move || match manager_id {
        Some(id) => cgroup::verify_id(&pin, Some(&id))
            .map(drop)
            .map_err(io::Error::other),
        None if cgroup::unlinked(pin.as_ref())? => {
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
    crate::isolation::systemd::bus::properties(unit, names, client::deadline())
}

pub(super) fn verify_monitor(unit: &str, output: &str) -> Result<(), String> {
    let pressure = property(output, "ManagedOOMMemoryPressure") == Some("kill");
    let scale = u64::from(u32::MAX);
    let limit = property(output, "ManagedOOMMemoryPressureLimit")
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
    Ours(Option<String>),
}

fn scope_record(unit: &str, expected: &str) -> Result<(ScopeRecord, Option<FailedScope>), String> {
    let names = ["LoadState", "ActiveState", "Result", "InvocationID"];
    let shown = properties(unit, &names)?;
    Ok(scope_record_from(expected, &shown))
}

fn scope_record_from(expected: &str, shown: &str) -> (ScopeRecord, Option<FailedScope>) {
    if property(shown, "LoadState") == Some("not-found") {
        return (ScopeRecord::Gone, None);
    }
    let Some(invocation) = property(shown, "InvocationID").filter(|id| valid_invocation(id)) else {
        return (ScopeRecord::Unidentified, None);
    };
    if invocation != expected {
        return (ScopeRecord::Other, None);
    }
    let result = property(shown, "Result").filter(|result| !result.is_empty());
    let failed = (result.is_some() && property(shown, "ActiveState") == Some("failed"))
        .then(|| FailedScope(invocation.to_owned()));
    (ScopeRecord::Ours(result.map(str::to_owned)), failed)
}

fn scope_killed(unit: &str, expected: &str) -> (Result<bool, String>, Option<FailedScope>) {
    let (record, failed) = match scope_record(unit, expected) {
        Ok(read) => read,
        Err(why) => return (Err(why), None),
    };
    (judge_scope_kill(unit, record), failed)
}

fn judge_scope_kill(unit: &str, record: ScopeRecord) -> Result<bool, String> {
    match record {
        // Default CollectMode keeps failed units. The held inode still supplies the oomd marks.
        ScopeRecord::Gone => Ok(false),
        ScopeRecord::Unidentified | ScopeRecord::Other => Err(not_this_scope(unit)),
        ScopeRecord::Ours(result) => result
            .map(|result| result == "oom-kill")
            .ok_or_else(|| format!("{unit} has no readable systemd result")),
    }
}

fn not_this_scope(unit: &str) -> String {
    format!("systemd no longer identifies {unit} as this run's scope")
}

#[cfg(test)]
mod reset_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rerun;
    use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};

    #[test]
    fn a_busy_machine_delays_the_count_of_written_bytes_and_does_not_lose_it() {
        use fastgate_base::{bounded_io::testing::queue_read, io_pool::WORKER_THREADS};
        // The readers serve the whole process, so only a process of its own may keep them busy.
        let name = "a_busy_machine_delays_the_count_of_written_bytes_and_does_not_lose_it";
        const ALONE: &str = "FG_BUSY_READERS_TEST_CHILD";
        if std::env::var_os(ALONE).is_none() {
            let output = rerun::again(module_path!(), name).env(ALONE, "1").output();
            rerun::passed(&output.expect("a process of its own"), name);
            return;
        }
        let dir = tempfile::tempdir().expect("fixture cgroup");
        let write = |file, text| std::fs::write(dir.path().join(file), text).expect("write");
        write("cgroup.subtree_control", "cpu io memory\n");
        write(
            "io.stat",
            "8:0 rbytes=1 wbytes=4096 rios=1 wios=1 dbytes=0 dios=0\n",
        );
        let pin = OwnedFd::from(std::fs::File::open(dir.path()).expect("pin"));
        let unit = HeldUnit::from_slice(dir.path(), pin);
        for _ in 0..WORKER_THREADS {
            let busy = || std::thread::sleep(Duration::from_millis(400));
            queue_read(Box::new(busy)).expect("occupy a reader");
        }
        assert_eq!(unit.write_bytes().expect("the count"), 4096);

        write("cgroup.subtree_control", "cpu memory\n");
        let why = unit.write_bytes().unwrap_err().to_string();
        assert_eq!(why, "its writes are not counted");
    }

    #[test]
    fn a_memory_sample_reads_only_local_events() {
        let dir = tempfile::tempdir().expect("fixture cgroup");
        let pin = OwnedFd::from(std::fs::File::open(dir.path()).expect("pin"));
        let write =
            |file, counters| std::fs::write(dir.path().join(file), counters).expect("write");
        write("memory.events", "max 5\noom 3\noom_kill 9\n");
        assert!(
            local_cap_events(&pin, dir.path(), None).is_err(),
            "the local file is required"
        );
        write("memory.events.local", "oom 0\noom_kill 9\n");
        assert!(
            local_cap_events(&pin, dir.path(), None)
                .unwrap_err()
                .contains("max")
        );
        write("memory.events.local", "max 7\noom 2\noom_kill 9\n");
        assert_eq!(
            local_cap_events(&pin, dir.path(), None),
            Ok(CapEvents {
                max: 7,
                oom: 2,
                kills: 9,
                cap_at_peak: None,
            })
        );
    }

    #[test]
    fn a_cap_warning_needs_a_new_local_max_and_peak_at_the_same_limit() {
        let dir = tempfile::tempdir().expect("fixture cgroup");
        let pin = OwnedFd::from(std::fs::File::open(dir.path()).expect("pin"));
        let write = |file, value| std::fs::write(dir.path().join(file), value).expect("write");
        write("memory.max", "4096");
        write("memory.peak", "2048");
        write("memory.events.local", "max 2\noom 0\noom_kill 0\n");
        let unit = HeldUnit::from_slice(dir.path(), pin);
        // The advisory reads have a 50 ms window. They run on this thread, so they never wait
        // behind the shared readers that other tests keep busy.
        let before = fastgate_base::bounded_io::testing::inline(|| unit.cap_baseline());
        let sampled = || {
            fastgate_base::bounded_io::testing::inline(|| {
                local_cap_events(&unit.fd, dir.path(), before)
                    .unwrap()
                    .cap_at_peak
            })
        };
        write("memory.events", "max 99\noom 0\noom_kill 0\n");

        write("memory.peak", "4096");
        assert_eq!(
            sampled(),
            None,
            "an old or descendant event is insufficient"
        );
        write("memory.events.local", "max 3\noom 0\noom_kill 0\n");
        write("memory.peak", "4095");
        assert_eq!(sampled(), None, "the peak was below the cap");

        write("memory.peak", "4096");
        assert_eq!(sampled(), Some(4096));
        write("memory.max", "2048");
        assert_eq!(sampled(), None, "the limit changed during the attempt");
    }

    /// At its cap the kernel reclaims, such as file cache, and nothing fails. Only an OOM event or
    /// a kill keeps a run's pass out, and so does a count that cannot be read.
    #[test]
    fn only_an_oom_or_a_kill_under_the_slice_cap_keeps_a_pass_out() {
        let dir = tempfile::tempdir().expect("fixture cgroup");
        let write = |counters| {
            std::fs::write(dir.path().join("memory.events.local"), counters).expect("write")
        };
        let failed = || slice_cap_hits(dir.path()).map(|hits| hits.failed());
        write("max 4700\noom 0\noom_kill 0\n");
        assert_eq!(failed(), Ok(false), "the kernel reclaimed, nothing failed");
        write("max 4700\noom 1\noom_kill 0\n");
        assert_eq!(failed(), Ok(true), "an allocation failed with no kill");
        write("max 0\noom 0\noom_kill 1\n");
        assert_eq!(failed(), Ok(true), "a process was killed for memory");
        write("max 4700\noom_kill 0\n");
        assert!(
            failed().is_err(),
            "a count that cannot be read proves nothing"
        );
    }

    #[test]
    fn an_oom_kill_without_a_local_cap_hit_counts_only_if_the_victim_is_local() {
        let dir = tempfile::tempdir().expect("fixture cgroup");
        let pin = OwnedFd::from(std::fs::File::open(dir.path()).expect("pin"));
        std::fs::write(
            dir.path().join("memory.events"),
            "max 1\noom 1\noom_kill 9\n",
        )
        .expect("hierarchical counters");
        let local = dir.path().join("memory.events.local");
        for kills in [0, 1] {
            std::fs::write(&local, format!("max 0\noom 0\noom_kill {kills}\n"))
                .expect("local counters");
            assert_eq!(
                local_cap_events(&pin, dir.path(), None),
                Ok(CapEvents {
                    max: 0,
                    oom: 0,
                    kills,
                    cap_at_peak: None,
                })
            );
        }
    }

    #[test]
    fn a_dead_launchers_scope_record_is_judged_without_touching_the_unit() {
        let unit = "fixture.scope";
        let ours = |result: Option<&str>| ScopeRecord::Ours(result.map(str::to_owned));
        assert_eq!(recorded_oom(unit, ours(Some("oom-kill"))), Ok(true));
        assert_eq!(recorded_oom(unit, ours(Some("exit-code"))), Ok(false));
        assert_eq!(recorded_oom(unit, ours(None)), Ok(false));
        assert_eq!(recorded_oom(unit, ScopeRecord::Gone), Ok(false));
        assert_eq!(recorded_oom(unit, ScopeRecord::Unidentified), Ok(false));
        assert!(recorded_oom(unit, ScopeRecord::Other).is_err());
    }

    #[test]
    fn reading_a_failed_scope_preserves_its_replacements_failure() {
        const MODE: &str = "FGQ_TEST_SCOPE_REPLACEMENT";
        const ORIGINAL: &str = "0123456789abcdef0123456789abcdef";
        if std::env::var_os(MODE).is_some() {
            assert_eq!(scope_killed("fixture.scope", ORIGINAL).0, Ok(true));
            return;
        }
        let fixture = tempfile::tempdir().expect("fixture");
        let bus = FakeSystemd::start(vec![
            Rule::reads().answer(Answer::Properties(reset_tests::failed_scope(ORIGINAL))),
            Rule::any().answer(Answer::Empty),
        ])
        .expect("fake systemd bus");
        let name = "reading_a_failed_scope_preserves_its_replacements_failure";
        let output = bus
            .point(&mut rerun::scripted(module_path!(), name, fixture.path()))
            .env(MODE, "1")
            .output()
            .expect("read the scope through the scripted manager");
        rerun::passed(&output, "the replaced scope");
        // Between the read and any later call, another activation can take the unit's name.
        let asked = bus.calls();
        assert!(
            asked.iter().all(|call| call.reads()),
            "reads only: {asked:?}"
        );
    }

    #[test]
    fn a_verified_slice_cap_explains_an_oom_also_recorded_for_its_launcher_scope() {
        let result = launcher_oom_cause(Some(2), Ok(true));
        assert!(
            matches!(result, Ok(Some(LauncherOom::SliceCap(2)))),
            "{result:?}"
        );

        let scope = recorded_oom("fixture.scope", ScopeRecord::Other);
        assert_eq!(
            launcher_oom_cause(Some(2), scope).unwrap_err(),
            not_this_scope("fixture.scope")
        );
    }

    #[test]
    fn a_launcher_scope_oom_explains_the_kill_when_the_slice_cap_is_unproved() {
        let result = launcher_oom_cause(None, Ok(true));
        assert!(matches!(result, Ok(Some(LauncherOom::Scope))), "{result:?}");
    }

    #[test]
    fn a_scope_reply_must_identify_the_pinned_inode_even_while_waiting() {
        let root = tempfile::tempdir().expect("fixture");
        let fd = Arc::new(OwnedFd::from(
            std::fs::File::open(root.path()).expect("pin"),
        ));
        let ino = rustix::fs::fstat(fd.as_ref()).expect("stat").st_ino;
        let unit = "fixture.scope";
        let dir = crate::isolation::systemd::cgroup::dir("/fixture.scope");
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

    /// A launcher scope systemd already collected cannot show its kill, but the slice still
    /// counts it, so a lost launcher's slice is stopped at once either way.
    #[test]
    fn a_lost_launchers_kill_shows_in_its_slice_after_its_scope_is_collected() {
        let root = tempfile::tempdir().expect("fixture");
        let slice = Slice {
            name: "lease.slice".into(),
            scope: "launcher.scope".into(),
            dir: root.path().to_owned(),
        };
        let run = root.path().join("run.slice");
        std::fs::create_dir(&run).expect("the run's slice, still populated");
        let events = |dir: &Path, kills: u64| {
            let text = format!("low 0\nhigh 0\nmax 0\noom 0\noom_kill {kills}\n");
            std::fs::write(dir.join("memory.events"), &text).expect("counters");
            std::fs::write(
                dir.join("memory.events.local"),
                "low 0\nhigh 0\nmax 0\noom 0\noom_kill 0\n",
            )
            .expect("local counters");
        };
        events(root.path(), 0);
        events(&run, 0);
        let pin = scope_kills::pin(root.path()).expect("pin the slice");
        assert!(!slice.launcher_lost_to_memory(&pin, None));
        events(root.path(), 1);
        assert!(
            slice.launcher_lost_to_memory(&pin, None),
            "a kill no remaining child holds"
        );
        events(root.path(), 0);
        std::fs::write(
            root.path().join("memory.events.local"),
            "max 3\noom 1\noom_kill 0\n",
        )
        .expect("a cap hit at the slice");
        assert!(slice.launcher_lost_to_memory(&pin, None), "the slice's cap");
    }

    /// A mark stands over an identity conflict only because the pin is proved to be the
    /// launcher's own scope, so a folder of that name without the launcher in it is not pinned.
    #[test]
    fn only_a_scope_that_holds_the_launcher_is_pinned_as_its_scope() {
        let root = tempfile::tempdir().expect("fixture");
        let slice = Slice {
            name: "lease.slice".into(),
            scope: "launcher.scope".into(),
            dir: root.path().to_owned(),
        };
        let pin = scope_kills::pin(root.path()).expect("pin the slice");
        assert!(
            slice.pin_launcher_scope(&pin, 4242).is_none(),
            "no scope yet"
        );
        let scope = root.path().join("launcher.scope");
        std::fs::create_dir(&scope).expect("fixture scope");
        std::fs::write(scope.join("cgroup.procs"), "41\n4243\n").expect("other processes");
        assert!(
            slice.pin_launcher_scope(&pin, 4242).is_none(),
            "a scope the launcher is not in may be another activation's"
        );
        std::fs::write(scope.join("cgroup.procs"), "41\n4242\n").expect("the launcher");
        assert!(slice.pin_launcher_scope(&pin, 4242).is_some());
    }

    #[test]
    fn a_lost_launchers_oomd_mark_is_read_through_the_scope_pin() {
        let dir = tempfile::tempdir_in("/dev/shm").expect("fixture");
        let path = dir.path().join("launcher.scope");
        std::fs::create_dir(&path).expect("fixture scope");
        let pin = scope_kills::pin(&path).expect("pin the launcher scope");
        assert_eq!(or_marked(Ok(false), Some(&pin), &path), Ok(false));
        rustix::fs::setxattr(
            &path,
            "user.oomd_kill",
            b"3",
            rustix::fs::XattrFlags::empty(),
        )
        .expect("record a fixture mark");
        std::fs::remove_dir(&path).expect("collect the launcher scope");
        assert_eq!(or_marked(Ok(false), Some(&pin), &path), Ok(true));
        assert_eq!(
            or_marked(Ok(false), None, &path),
            Ok(false),
            "with no pin the mark is gone with the scope"
        );
        // The pin was proved to be this run's scope, so its mark stands over a conflict about
        // whichever unit holds the name now.
        let conflict = Err("another activation".to_owned());
        assert_eq!(or_marked(conflict, Some(&pin), &path), Ok(true));
    }
}
