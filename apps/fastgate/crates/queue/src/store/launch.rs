//! A lease's launch record, `leases/<run>.run`: how far the run's command has got, and the slice,
//! scope or process group it runs in. A cancel reads it to reach the command and nothing else, and
//! liveness reads it to follow the run's slice. It changes only under the admission lock.

use super::open::read_small;
use super::reservation::Reservation;
use super::{Admission, Store, io, staged};
use crate::model::{FORMAT, Registration, RunId};
use fastgate_diag::{Diagnostic, codes::queue as code};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, CWD, Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How far a run's command has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    /// The lease is granted; the command has not been started.
    Admitted,
    /// The command is being started in its scope.
    Launching,
    /// The supervisor owns the tree. The receipt proves when its payload passes the start gate.
    Running,
    /// The command has exited; the run's leftovers are being stopped.
    Ended,
    /// A stage a later version wrote. Read as `Launching`: the command may run.
    #[serde(other)]
    Unknown,
}

/// The launch record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchRecord {
    pub format: u32,
    pub stage: Stage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
    /// The lease's durable registration sequence. Older records only named the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered: Option<u64>,
    /// The unique acknowledgement reserved by the starter before spawning the launcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack: Option<String>,
    /// The run's slice, its unit name, and its cgroup folder.
    #[serde(default)]
    pub slice: Option<String>,
    #[serde(default)]
    pub slice_dir: Option<PathBuf>,
    /// The scope the command runs in.
    #[serde(default)]
    pub scope: Option<String>,
    /// Proof created by the user manager, independent of the launch phase.
    #[serde(
        default,
        skip_serializing_if = "crate::scope::SliceOwnership::unverified"
    )]
    pub(crate) slice_ownership: crate::scope::SliceOwnership,
    /// The launcher itself, regardless of which tree it supervises.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervisor: Option<(u32, u64)>,
    /// Without systemd: the command's process group leader, and its start time.
    #[serde(default)]
    pub group: Option<(u32, u64)>,
    /// Successful reader lookups from the exact live launch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) output_reads: Vec<super::OutputRead>,
    /// Only new child grants may return their reservation before exec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reservation: Option<Reservation>,
    #[serde(default, skip_serializing_if = "super::compiler::Phase::is_base")]
    pub(crate) compiler_cpu: super::compiler::Phase,
}

impl LaunchRecord {
    pub(crate) fn owns_worker_parent(&self) -> Result<bool, String> {
        let Some((pid, birth)) = self.supervisor else {
            return Ok(false);
        };
        let parent = rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get() as u32);
        Ok(parent == Some(pid) && crate::machine::procs::running(pid, birth)?)
    }

    pub fn admitted() -> Self {
        Self {
            format: FORMAT,
            stage: Stage::Admitted,
            boot_id: None,
            registered: None,
            ack: None,
            slice: None,
            slice_dir: None,
            scope: None,
            slice_ownership: Default::default(),
            supervisor: None,
            group: None,
            output_reads: Vec::new(),
            reservation: None,
            compiler_cpu: super::compiler::Phase::Base,
        }
    }

    pub(crate) fn for_ticket(ticket: &crate::model::Ticket) -> Self {
        let mut launch = Self::admitted();
        launch.registered = Some(ticket.seq);
        launch.reservation = ticket.allocation_parent().map(|_| Reservation::Reserved);
        launch
    }

    pub(crate) fn before_launch(&self) -> bool {
        self.stage == Stage::Admitted && self.reservation.is_none_or(Reservation::is_initial)
    }

    pub(crate) fn awaiting_attachment(&self) -> bool {
        self.stage == Stage::Launching
            && self
                .reservation
                .is_none_or(|state| !state.has_exec_permission())
    }

    /// The exact published grant has no evidence of a launch attempt.
    pub(in crate::store) fn pristine_for(&self, registration: &Registration) -> bool {
        self.ack.is_none() && self.before_launch() && self.without_attachment(registration)
    }

    /// The reserved launch retired without ever attaching or opening its exec gate.
    pub(super) fn retired_unstarted_ack(&self, registration: &Registration) -> Option<&str> {
        self.ack.as_deref().filter(|_| {
            self.stage == Stage::Ended
                && self.reservation.is_none_or(Reservation::is_initial)
                && self.without_attachment(registration)
        })
    }

    fn without_attachment(&self, registration: &Registration) -> bool {
        let Self {
            format: FORMAT,
            stage: _,
            boot_id: Some(_),
            registered: Some(seq),
            ack: _,
            slice: None,
            slice_dir: None,
            scope: None,
            slice_ownership: crate::scope::SliceOwnership::Unverified,
            supervisor: None,
            group: None,
            output_reads,
            reservation: _,
            compiler_cpu: super::compiler::Phase::Base,
        } = self
        else {
            return false;
        };
        *seq == registration.seq && output_reads.is_empty()
    }

    pub(crate) fn on_this_boot(&self) -> fastgate_diag::Result<bool> {
        Ok(match self.boot_id.as_deref() {
            Some(id) => id == super::boot_id()?,
            None => true, // Accept format-1 records from before boot IDs were added.
        })
    }

    /// Stop the verified slice from this boot. A name alone carries no permission to stop it.
    pub fn stop_verified_slice(&self) -> bool {
        self.on_this_boot().is_ok_and(|same| same)
            && self
                .slice_dir
                .as_deref()
                .and_then(crate::scope::Slice::from_dir)
                .filter(|slice| self.slice.as_deref() == Some(slice.name.as_str()))
                .is_some_and(|slice| slice.stop_owned(&self.slice_ownership, false).is_ok())
    }

    pub(crate) fn pending_creation(&self) -> bool {
        matches!(
            self.slice_ownership,
            crate::scope::SliceOwnership::Created { .. }
                | crate::scope::SliceOwnership::Submitting { .. }
        )
    }

    /// Whether the run's own processes are still there, apart from its lease's lock: its slice
    /// holds a process, or without systemd its process group still exists.
    pub fn presence(&self) -> Presence {
        match self.on_this_boot() {
            Ok(true) => {}
            Ok(false) => return Presence::Absent,
            Err(d) => return Presence::Unknown(d.cause),
        }
        if self.pending_creation() {
            return Presence::Retiring;
        }
        if matches!(
            self.slice_ownership,
            crate::scope::SliceOwnership::Claimed { .. }
        ) {
            return Presence::Absent;
        }
        if let Some(dir) = &self.slice_dir {
            if matches!(
                self.slice_ownership,
                crate::scope::SliceOwnership::Owned { .. }
            ) {
                return owned_presence(dir, &self.slice_ownership);
            }
            // Old records have no ownership claim. Preserve their legacy liveness check.
            return match populated(dir) {
                Ok(true) => Presence::Present,
                Ok(false) => Presence::Absent,
                Err(why) => Presence::Unknown(why),
            };
        }
        match (self.group, &self.stage) {
            (Some((pid, start)), _) => crate::machine::procs::group_presence(pid, start),
            (None, Stage::Admitted) if self.before_launch() => Presence::Absent,
            (None, Stage::Ended) => Presence::Absent,
            // The launcher cannot start without acquiring the admission lock and finding the
            // starter's lease still locked. A handoff that has lost that lock is revocable.
            (None, Stage::Launching) if self.awaiting_attachment() && self.ack.is_some() => {
                Presence::Absent
            }
            (None, _) => Presence::Unknown(format!(
                "its command may be running, but its launch record is at {:?} and names no slice \
                 or process group",
                self.stage
            )),
        }
    }
}

/// What is known about a run's own processes, apart from its lease's lock. Only `Absent` lets a
/// lease go; a reading that fails is `Unknown`, which keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    Present,
    /// A slice may still be created, or is empty and linked. Keep its grant until proved gone.
    Retiring,
    Absent,
    Unknown(String),
}

/// Whether the cgroup at `dir` or any cgroup below it holds a process. A cgroup that is gone holds
/// none, because the kernel removes only an empty one; a `cgroup.events` that cannot be read or
/// says nothing about it is an error, never empty.
pub fn populated(dir: &Path) -> Result<bool, String> {
    let name = dir.to_path_buf();
    let path = dir.join("cgroup.events");
    let text = crate::bounded_io::with_deadline(move || named_population_file(&name))
        .map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
    text.map(|text| parse_population(&path, &text))
        .transpose()
        .map(|populated| populated.unwrap_or(false))
}

fn named_population_file(dir: &Path) -> std::io::Result<Option<String>> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let pin = match fs::open(dir, flags, Mode::empty()) {
        Ok(pin) => pin,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let events = crate::bounded_io::retirement_file(&pin, "cgroup.events")?;
    if events.is_none() {
        // Legacy callers ask about the current name. Unlink of our pin cannot
        // account for a successor at that name.
        match fs::statat(CWD, dir, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => {}
            Err(e) => return Err(e.into()),
            Ok(_) => return Err(std::io::Error::other("another cgroup occupies the name")),
        }
    }
    Ok(events)
}

pub(crate) fn populated_owned(dir: &Path, pin: &OwnedFd) -> Result<bool, String> {
    Ok(owned_population(dir, pin)?.unwrap_or(false))
}

pub(crate) fn owned_presence(dir: &Path, ownership: &crate::scope::SliceOwnership) -> Presence {
    match ownership.pin_if_present(dir) {
        Ok(Some(pin)) => match owned_population(dir, &pin) {
            Ok(Some(true)) => Presence::Present,
            Ok(Some(false)) => Presence::Retiring,
            Ok(None) => Presence::Absent,
            Err(why) => Presence::Unknown(why),
        },
        Ok(None) => Presence::Absent,
        Err(why) => Presence::Unknown(why.to_string()),
    }
}

fn owned_population(dir: &Path, pin: &OwnedFd) -> Result<Option<bool>, String> {
    let path = dir.join("cgroup.events");
    let error = |e| format!("{} cannot be read: {e}", path.display());
    let pin = pin.try_clone().map_err(error)?;
    #[cfg(test)]
    let stall = crate::scope::take_counter_stall();
    crate::bounded_io::with_deadline(move || {
        #[cfg(test)]
        crate::scope::stall_probe(stall);
        crate::bounded_io::retirement_file(&pin, "cgroup.events")
    })
    .map_err(error)?
    .map(|text| parse_population(&path, &text))
    .transpose()
}

fn parse_population(file: &Path, text: &str) -> Result<bool, String> {
    match text
        .lines()
        .find_map(|l| l.trim().strip_prefix("populated "))
    {
        Some("1") => Ok(true),
        Some("0") => Ok(false),
        _ => Err(format!("{} says nothing of `populated`", file.display())),
    }
}

impl Store {
    /// Where `run`'s launch record is.
    pub(crate) fn launch_path(&self, run: &RunId) -> PathBuf {
        self.dir("leases").join(format!("{run}.run"))
    }

    /// `run`'s launch record, or `None` when there is none. One that cannot be read, or is in
    /// another format, is FG8003: nothing is known about where the command runs.
    pub fn launch_record(&self, run: &RunId) -> fastgate_diag::Result<Option<LaunchRecord>> {
        let path = self.launch_path(run);
        let Some(bytes) = read_small(&path)? else {
            return Ok(None);
        };
        let unreadable = |why: String| {
            Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                format!("{} cannot be read: {why}", path.display()),
            ))
        };
        let record: LaunchRecord =
            serde_json::from_slice(&bytes).map_err(|e| unreadable(e.to_string()))?;
        if record.format != FORMAT {
            return Err(unreadable(format!("it is in format {}", record.format)));
        }
        Ok(Some(record))
    }

    /// Whether the processes of the lease at `lease` are still there, apart from its lock. A lease
    /// with no launch record has lost it, because the record is written first and retired last.
    pub(crate) fn presence_of(&self, lease: &Path) -> Presence {
        let run = lease
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| RunId::new(s).ok());
        let Some(run) = run else {
            return Presence::Unknown(format!("{} names no run", lease.display()));
        };
        match self.launch_record(&run) {
            Ok(Some(record)) => {
                let presence = record.presence();
                // A lost reply can leave the monitor claim as the only evidence of submission.
                if presence != Presence::Absent
                    || !record.slice_ownership.unverified()
                    || record.supervisor.is_some()
                    || record.group.is_some()
                    || !matches!(record.on_this_boot(), Ok(true))
                {
                    return presence;
                }
                match self.has_pending_monitor(&run, &record) {
                    Ok(true) => Presence::Retiring,
                    Ok(false) => Presence::Absent,
                    Err(d) => Presence::Unknown(d.cause),
                }
            }
            Ok(None) => Presence::Unknown(format!("run {run} has a lease but no launch record")),
            Err(d) => Presence::Unknown(d.cause.clone()),
        }
    }

    pub(crate) fn stage_launch(
        &self,
        run: &RunId,
        record: &LaunchRecord,
        end: std::time::Instant,
    ) -> fastgate_diag::Result<staged::Prepared> {
        let (path, bytes) = self.launch_update(run, record)?;
        staged::Prepared::new(path, bytes, end, false)
    }

    pub(crate) fn commit_launch(
        &self,
        _: &Admission,
        registration: &Registration,
        before: &LaunchRecord,
        prepared: staged::Prepared,
    ) -> fastgate_diag::Result<staged::Installed> {
        if self.registered_launch(registration)? != *before {
            return Err(super::job_record::refused(
                &registration.run,
                "its launch changed during staging",
            ));
        }
        prepared.check_parent(self.pinned("leases"))?;
        prepared.install(true)
    }

    /// Writes `run`'s launch record, under the admission lock.
    pub(crate) fn write_launch(
        &self,
        _: &Admission,
        run: &RunId,
        record: &LaunchRecord,
    ) -> fastgate_diag::Result<()> {
        let (path, bytes) = self.launch_update(run, record)?;
        let tmp = self.dir("leases").join(format!(".launch-{run}"));
        std::fs::write(&tmp, bytes).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }

    pub(crate) fn launch_update(
        &self,
        run: &RunId,
        record: &LaunchRecord,
    ) -> fastgate_diag::Result<(PathBuf, Vec<u8>)> {
        let path = self.launch_path(run);
        let mut record = record.clone();
        record.boot_id = Some(super::boot_id()?.to_owned());
        let bytes = serde_json::to_vec(&record).map_err(|e| io(&path, "written", &e.into()))?;
        Ok((path, bytes))
    }

    /// Get the launch state of this registration only. No caller may update a successor's
    /// state using the same human-readable ID.
    pub(crate) fn registered_launch(
        &self,
        registration: &Registration,
    ) -> fastgate_diag::Result<LaunchRecord> {
        self.check_pinned()?;
        let run = &registration.run;
        let lease = self.read_lease(&self.lease_path(run))?;
        let record = self.launch_record(run)?;
        match (lease, record) {
            (Some(l), Some(r))
                if r.on_this_boot()?
                    && l.ticket.registration() == *registration
                    && r.registered.is_none_or(|seq| seq == registration.seq) =>
            {
                Ok(r)
            }
            _ => Err(Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                format!("run {run} no longer has registration {}", registration.seq),
            ))),
        }
    }

    /// Move one owned launch, under the admission lock, without changing its identity.
    pub(crate) fn end_launch(
        &self,
        a: &Admission,
        registration: &Registration,
        ack: &str,
    ) -> fastgate_diag::Result<()> {
        let mut record = self.launch_for_ack(registration, ack)?;
        record.stage = Stage::Ended;
        self.write_launch(a, &registration.run, &record)
    }

    /// Close the exact pending creation after proving it cannot leave a slice behind.
    pub(crate) fn finish_unstarted(
        &self,
        a: &Admission,
        registration: &Registration,
        ack: &str,
    ) -> fastgate_diag::Result<()> {
        let mut record = self.launch_for_ack(registration, ack)?;
        record.stage = Stage::Ended;
        record.slice = None;
        record.slice_dir = None;
        record.scope = None;
        record.slice_ownership = Default::default();
        self.write_launch(a, &registration.run, &record)?;
        self.confirm_monitor(a, ack)
    }

    /// An exact retired-before-attachment record also needs the absence of a pending submission.
    pub(crate) fn settled_unstarted_ack<'record>(
        &self,
        registration: &Registration,
        record: &'record LaunchRecord,
    ) -> fastgate_diag::Result<Option<&'record str>> {
        let Some(ack) = record.retired_unstarted_ack(registration) else {
            return Ok(None);
        };
        Ok((!self.has_pending_monitor(&registration.run, record)?).then_some(ack))
    }

    pub(super) fn launch_for_ack(
        &self,
        registration: &Registration,
        ack: &str,
    ) -> fastgate_diag::Result<LaunchRecord> {
        let record = self.registered_launch(registration)?;
        if record.ack.as_deref() != Some(ack) {
            return Err(Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                format!(
                    "run {} has a different launch acknowledgement",
                    registration.run
                ),
            )));
        }
        Ok(record)
    }
}
