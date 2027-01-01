//! A lease's launch record, `leases/<run>.run`: how far the run's command has got, and the slice,
//! scope or process group it runs in. A cancel reads it to reach the command and nothing else, and
//! liveness reads it to follow the run's slice. It changes only under the admission lock.

mod phase;

use super::open::read_small;
use super::reservation::Reservation;
use super::{Admission, Presence, Store, io, staged};
use crate::scope::SliceOwnership;
use fastgate_base::RunId;
use fastgate_base::process::Identity;
use fastgate_base::widths::Widths;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::isolation::handle::Handle;
use fastgate_exec::isolation::stop::StopStep;
use fastgate_exec::isolation::{Backend, Reopened};
use fastgate_schedule::model::{FORMAT, Registration};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub use phase::LaunchPhase;
pub(crate) use phase::{AttachedTree, Illegal, LaunchMove};

#[cfg(all(test, target_os = "linux"))]
pub(in crate::store) mod crash_tests;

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
    /// The enclosing run's acknowledgement whose witness ledger proves whether the shared unit
    /// has emptied. Set only on supplemental claims so `ack` stays reserved for a real launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) witness_ack: Option<String>,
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
    /// The run's unit, as a backend with no flat fields of its own names it: a run Job or a
    /// session. A slice or a process group is named by the fields above and never here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Handle>,
    /// Only new child grants may return their reservation before exec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reservation: Option<Reservation>,
    /// Ordinary cases observed sharing this runner's own grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cases: Option<u32>,
    /// Width published under admission, without replacing the locked original lease.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expanded_threads: Option<u32>,
    /// The memory the run has now, written once the kernel's limit is up. A reader that does not know
    /// it charges the original grant, or what the run uses when that is more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expanded_memory: Option<u64>,
    /// What the run is charged for beyond the memory it has: what it is about to have, for as long as
    /// nobody knows whether its limit went up, and what it borrows. No command inside the run may count
    /// on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) promised_memory: Option<u64>,
    /// The coordinator has permanently released the rest of its CPU grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) remaining_threads: Option<u32>,
    /// The run went below its grant for another run, so its memory says little about its grant.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) gave_way: bool,
    /// Whether a command launched through the queue follows live job counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) exec_follows: Option<bool>,
    /// Runs that could start or grow when this one released threads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) yielded_to: Vec<RunId>,
    /// The boot clock when the run last got another width. The file is written for its memory too, so
    /// the file's own time does not say this. A record of an older version has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) width_since_ms: Option<u64>,
    /// What the run held since it began to wait, for the record of its command. Whichever of its
    /// processes changes the width notes it here, so no change is missed.
    #[serde(default, skip_serializing_if = "Widths::is_empty")]
    pub(crate) widths: Widths,
    /// The run had more threads than its grant at some time, on a machine that lends. A run that is
    /// stopped gives them back as its last targets end, so its width at the end does not say this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) borrowed: bool,
    /// Part of the original charge reserved for services outside the run's cgroup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) external_memory: Option<std::num::NonZeroU64>,
    /// Local containers of a prepared generation. Only their memory counters are read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) containers: Option<Vec<String>>,
    /// A borrower can pin or unpin an existing generation at the same hard limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) service_fixed: Option<bool>,
    /// Last settled charge for this generation, valid only for the same history file revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) service_reading: Option<crate::history::service::Reading>,
    /// Prepared services pinned at least once by this worker, even after the copy is returned.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub(crate) used_services: std::collections::BTreeSet<String>,
    /// Independently owned services still charged to this exact registration.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub(crate) external_services: std::collections::BTreeSet<String>,
}

impl LaunchRecord {
    pub(crate) fn owns_worker_parent(&self) -> Result<bool, String> {
        let Some((pid, birth)) = self.supervisor else {
            return Ok(false);
        };
        let parent = fastgate_base::process::Identity::parent_pid().map_err(|e| e.to_string())?;
        Ok(parent == Some(pid) && crate::machine::procs::running(pid, birth)?)
    }

    pub fn admitted() -> Self {
        Self {
            format: FORMAT,
            stage: Stage::Admitted,
            boot_id: None,
            registered: None,
            ack: None,
            witness_ack: None,
            slice: None,
            slice_dir: None,
            scope: None,
            slice_ownership: Default::default(),
            supervisor: None,
            group: None,
            unit: None,
            reservation: None,
            cases: None,
            expanded_threads: None,
            expanded_memory: None,
            promised_memory: None,
            remaining_threads: None,
            gave_way: false,
            exec_follows: None,
            yielded_to: Vec::new(),
            width_since_ms: None,
            widths: Widths::default(),
            borrowed: false,
            external_memory: None,
            containers: None,
            service_fixed: None,
            service_reading: None,
            used_services: Default::default(),
            external_services: Default::default(),
        }
    }

    pub(crate) fn for_ticket(ticket: &fastgate_schedule::model::Ticket) -> Self {
        let mut launch = Self::admitted();
        launch.registered = Some(ticket.seq);
        launch.reservation = ticket.allocation_parent().map(|_| Reservation::Reserved);
        launch
    }

    /// Build a supplemental claim's record from its enclosing run's process-tree identity.
    /// Per-registration accounting stays empty so a claim-only lease never inherits its parent's
    /// live width, reservations or external service charges.
    pub(crate) fn for_supplemental_claim(parent: Self, seq: u64) -> Self {
        let Self {
            format: _,
            stage,
            boot_id,
            registered: _,
            ack,
            witness_ack,
            slice,
            slice_dir,
            scope,
            slice_ownership,
            supervisor,
            group,
            unit,
            reservation: _,
            cases: _,
            expanded_threads: _,
            expanded_memory: _,
            promised_memory: _,
            remaining_threads: _,
            gave_way: _,
            exec_follows: _,
            yielded_to: _,
            width_since_ms: _,
            widths: _,
            borrowed: _,
            external_memory: _,
            containers: _,
            service_fixed: _,
            service_reading: _,
            used_services: _,
            external_services: _,
        } = parent;
        Self {
            format: FORMAT,
            stage,
            boot_id,
            registered: Some(seq),
            ack: None,
            witness_ack: ack.or(witness_ack),
            slice,
            slice_dir,
            scope,
            slice_ownership,
            supervisor,
            group,
            unit,
            reservation: None,
            cases: None,
            expanded_threads: None,
            expanded_memory: None,
            promised_memory: None,
            remaining_threads: None,
            gave_way: false,
            exec_follows: None,
            yielded_to: Vec::new(),
            width_since_ms: None,
            widths: Widths::default(),
            borrowed: false,
            external_memory: None,
            containers: None,
            service_fixed: None,
            service_reading: None,
            used_services: Default::default(),
            external_services: Default::default(),
        }
    }

    /// The acknowledgement that names this run's witness ledger: its own launch, or the enclosing
    /// run's launch on a supplemental claim.
    pub(crate) fn witness_ack(&self) -> Option<&str> {
        self.ack.as_deref().or(self.witness_ack.as_deref())
    }

    pub(crate) fn before_launch(&self) -> bool {
        matches!(LaunchPhase::read(self), LaunchPhase::Admitted { .. })
            && self.reservation.is_none_or(Reservation::is_initial)
    }

    pub(crate) fn awaiting_attachment(&self) -> bool {
        LaunchPhase::read(self).starting()
            && self
                .reservation
                .is_none_or(|state| !state.has_exec_permission())
    }

    /// Whether the record was written on this boot. Every write stamps the boot, so a record
    /// without one tells nothing about where its command runs.
    pub(crate) fn on_this_boot(&self) -> fastgate_diag::Result<bool> {
        match self.boot_id.as_deref() {
            Some(id) => Ok(id == super::boot_id()?),
            None => Err(Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                "a launch record names no boot, so where its command runs is unknown",
            ))),
        }
    }

    /// Stop the verified slice from this boot. A name alone carries no permission to stop it.
    pub fn stop_verified_slice(&self) -> bool {
        self.on_this_boot().is_ok_and(|same| same)
            && LaunchPhase::read(self)
                .unit()
                .filter(|unit| matches!(unit, Handle::Slice { .. }))
                .is_some_and(|unit| stop_recorded(unit, StopStep::Polite).is_ok())
    }

    /// Whether the record names a slice whose creation was submitted but not yet shown done.
    pub(crate) fn pending_creation(&self) -> bool {
        matches!(
            LaunchPhase::read(self).ownership(),
            Some(SliceOwnership::Created { .. } | SliceOwnership::Submitting { .. })
        )
    }

    /// Whether the run's own processes are still there, apart from its lease's lock, as the
    /// backend that names its unit tells from the record alone, without the ledger a group's
    /// launcher kept: [`Store::launch_presence`] reads that too.
    #[cfg(test)]
    pub(crate) fn presence(&self) -> Presence {
        self.presence_with(&|unit, supervisor| match Backend::naming(unit) {
            Ok(backend) => backend.presence(unit, supervisor),
            Err(why) => Presence::Unknown(why),
        })
    }

    /// As [`presence`](Self::presence), asking `ask` about the unit the record names.
    pub(crate) fn presence_with(
        &self,
        ask: &dyn Fn(&Handle, Option<&Identity>) -> Presence,
    ) -> Presence {
        match self.on_this_boot() {
            Ok(true) => {}
            Ok(false) => return Presence::Absent,
            Err(d) => return Presence::Unknown(d.cause),
        }
        let phase = LaunchPhase::read(self);
        if let Some(presence) = phase.unit_presence(ask) {
            return presence;
        }
        match phase {
            LaunchPhase::Admitted { .. } if self.before_launch() => Presence::Absent,
            LaunchPhase::Ended { .. } => Presence::Absent,
            // The launcher cannot start without acquiring the admission lock and finding the
            // starter's lease still locked. A handoff that has lost that lock is revocable.
            LaunchPhase::Launching if self.awaiting_attachment() && self.ack.is_some() => {
                Presence::Absent
            }
            _ => Presence::Unknown(format!(
                "its command may be running, but its launch record is at {:?} and names no slice \
                 or process group",
                self.stage
            )),
        }
    }
}

/// Stops the unit a record names through the backend that names it, and returns once it is shown
/// gone. A unit that cannot be found again from its name is an error, so the record is kept.
pub(crate) fn stop_recorded(unit: &Handle, step: StopStep) -> Result<(), String> {
    match Backend::naming(unit)?.reopen(unit)? {
        Reopened::Unit(unit) => unit.stop(step).map(|_| ()),
        Reopened::Gone(_) => Ok(()),
    }
}

impl Store {
    /// Whether the run `record` describes still has processes, apart from its lease's lock, as the
    /// backend that names its unit tells: its slice holds a process, or without systemd its
    /// process group, or a process its launcher's ledger named or one descended from them, still
    /// runs.
    pub fn launch_presence(&self, record: &LaunchRecord) -> Presence {
        let ledger = self.ledger_of(record);
        record.presence_with(&|unit, supervisor| match Backend::naming(unit) {
            Ok(backend) => backend.presence_in(unit, supervisor, ledger.as_deref()),
            Err(why) => Presence::Unknown(why),
        })
    }

    /// The processes that keep the run `record` describes present, as far as its backend names them.
    pub(super) fn launch_occupants(&self, record: &LaunchRecord) -> Vec<u32> {
        let phase = LaunchPhase::read(record);
        let backend = phase
            .unit()
            .and_then(|unit| Some((Backend::naming(unit).ok()?, unit)));
        let ledger = self.ledger_of(record);
        backend.map_or_else(Vec::new, |(backend, unit)| {
            backend.occupants(unit, ledger.as_deref())
        })
    }

    /// The ledger the launcher of `record`'s run kept of its tree's members, where it has one.
    pub(crate) fn ledger_of(&self, record: &LaunchRecord) -> Option<PathBuf> {
        let ack = record.witness_ack()?;
        Some(crate::machine::witness::witness_file(
            &self.dir("launch").join(ack),
        ))
    }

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
        let Some(run) = super::run_of(lease) else {
            return Presence::Unknown(format!("{} names no run", lease.display()));
        };
        match self.launch_record(&run) {
            Ok(Some(record)) => {
                let presence = self.launch_presence(&record);
                if presence == Presence::Absent && !record.external_services.is_empty() {
                    return Presence::Present;
                }
                let phase = LaunchPhase::read(&record);
                // A lost reply can leave the monitor claim as the only evidence of submission.
                if presence != Presence::Absent
                    || phase.ownership().is_some_and(|owned| !owned.unverified())
                    || record.supervisor.is_some()
                    || matches!(phase.unit(), Some(Handle::Group { .. }))
                    || !matches!(record.on_this_boot(), Ok(true))
                {
                    return presence;
                }
                match self.pending_monitor(&run, &record) {
                    Ok(Some(_)) => Presence::Retiring,
                    Ok(None) => Presence::Absent,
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
        staged::Prepared::new(path, bytes, end)
    }

    pub(crate) fn commit_launch(
        &self,
        _: &Admission,
        registration: &Registration,
        before: &LaunchRecord,
        prepared: staged::Prepared,
    ) -> fastgate_diag::Result<staged::Installed> {
        if self.registered_launch(registration)? != *before {
            return Err(Box::new(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!(
                    "job {} cannot run because its launch changed during staging",
                    registration.run
                ),
            )));
        }
        prepared.check_parent(self.pinned("leases"))?;
        prepared.install()
    }

    /// Writes `run`'s launch record, under the admission lock.
    pub(crate) fn write_launch(
        &self,
        _: &Admission,
        run: &RunId,
        record: &LaunchRecord,
    ) -> fastgate_diag::Result<()> {
        if !record.external_services.is_empty() {
            let stage = self.stage_launch(run, record, staged::deadline())?;
            stage.check_parent(self.pinned("leases"))?;
            return stage.install()?.sync();
        }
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
        let bytes = crate::records::encode(&path, &record, "written")?;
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
        record.advance(LaunchMove::End).map_err(illegal)?;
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
        record
            .advance(LaunchMove::FinishUnstarted)
            .map_err(illegal)?;
        self.write_launch(a, &registration.run, &record)?;
        self.confirm_monitor(a, ack)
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

/// A move a writer asked for that the record's phase does not allow: the record changed under it.
pub(crate) fn illegal(fault: Illegal) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("the launch record cannot change this way: {fault}"),
    ))
}
