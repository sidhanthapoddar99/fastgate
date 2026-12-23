//! Serialize memory retirements under admission. Work that survived the last retirement only gets
//! another decision after retirement finishes or loses ownership proof, and memory is sampled again.
//!
//! Every launcher runs the same election, so a fault in it must never read as a reason to stop the
//! run of the launcher that met it: they would all stop. A candidate whose record cannot be read is
//! passed over, and a decision that cannot be written still stands, because the next launcher to
//! look comes to the same one for as long as the elected run is there.

use super::open::read_small;
use super::{LaunchRecord, Liveness, Presence, Store};
use crate::launch::Watch;
use crate::machine::procs::Signal;
use crate::machine::units::group::members as group;
use crate::machine::{procs, witness};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::{Lease, Registration};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "memory-retirement.json";
const LOW: &str = "machine memory low";
const PSI_SEEN: &str = "memory-psi-boot";

enum PressureAvailability {
    Optional,
    Required,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Retirement {
    Watching,
    Stopping {
        boot: String,
        victim: Registration,
        why: String,
    },
    Recovering {
        boot: String,
        victim: Registration,
        why: String,
    },
}

pub(crate) enum Orphan {
    Gone,
    Retiring,
    UnverifiedTree,
}

impl Retirement {
    fn victim(&self) -> Option<(&str, &Registration, &str)> {
        match self {
            Self::Watching => None,
            Self::Stopping { boot, victim, why } | Self::Recovering { boot, victim, why } => {
                Some((boot, victim, why))
            }
        }
    }
}

impl Store {
    pub(crate) fn memory_stop(
        &self,
        caller: &Registration,
        watch: &Watch,
    ) -> Result<Option<String>> {
        let state = self.memory_state()?;
        if let Some(why) = reason(&state, caller) {
            return Ok(Some(why));
        }
        let reading = watch.sample();
        if let Ok(reading) = &reading
            && reading.full10.is_some()
        {
            // A watcher can be the first reader if PSI was unavailable when its work started.
            // Failure to record it cannot justify stopping unrelated running work.
            let _ = self.observe_pressure(reading.full10);
        }
        if matches!(state, Retirement::Watching)
            && reading.is_ok_and(|reading| reading.breach(watch.floor).is_none())
        {
            return Ok(None);
        }
        // An early observation only wakes the controller. The one that authorizes a retirement
        // is read under the same lock as the selection and after the last victim has retired.
        let _admission = self.admission()?;
        self.check_pinned()?;
        self.step_retirement(Some((caller, watch)))
    }

    fn step_retirement(&self, poll: Option<(&Registration, &Watch)>) -> Result<Option<String>> {
        let current = self.memory_state()?;
        let caller = poll.map(|(caller, _)| caller);
        if let Some(why) = caller.and_then(|r| reason(&current, r)) {
            return Ok(Some(why));
        }
        if let Some((boot, victim, why)) = current.victim() {
            match self.takeover(victim) {
                Ok(Some(record)) => {
                    if matches!(current, Retirement::Stopping { .. }) {
                        // Without it the decision on file still names this run.
                        let _ = self.write_memory_state(&Retirement::Recovering {
                            boot: boot.to_owned(),
                            victim: victim.clone(),
                            why: why.to_owned(),
                        });
                    }
                    match self.retire_orphan(victim, &record) {
                        Ok(Orphan::Gone) => {}
                        Ok(Orphan::UnverifiedTree) => {
                            // Kernel presence keeps the lease charged. Release only the
                            // retirement decision so the next poll takes a fresh sample. When
                            // that cannot be written, this look goes on to a new decision.
                            if self.write_memory_state(&Retirement::Watching).is_ok() {
                                return Ok(None);
                            }
                        }
                        // A failed probe keeps the retirement pending. Never make another
                        // launcher stop its own run because recovery failed.
                        Ok(Orphan::Retiring) | Err(_) => return Ok(None),
                    }
                }
                Ok(None) => {}
                Err(()) => return Ok(None),
            }
        }
        let next = match poll {
            Some((caller, watch)) => self.elect(caller, watch)?,
            None => Retirement::Watching,
        };
        if !matches!(
            (&current, &next),
            (Retirement::Watching, Retirement::Watching)
        ) && self.write_memory_state(&next).is_err()
        {
            self.stop_unwritten(caller, &next);
        }
        Ok(caller.and_then(|r| reason(&next, r)))
    }

    /// Acts on a decision that could not be written. The elected run's own launcher stops it, once
    /// it looks and elects it too. A run whose launcher is gone is stopped here, because no later
    /// look would find the decision and take it over.
    fn stop_unwritten(&self, caller: Option<&Registration>, decision: &Retirement) {
        if let Some((_, victim, _)) = decision.victim()
            && caller != Some(victim)
            && let Ok(Some(record)) = self.takeover(victim)
        {
            // What is left of it keeps its charge, and the next look elects it again.
            let _ = self.retire_orphan(victim, &record);
        }
    }

    fn elect(&self, caller: &Registration, watch: &Watch) -> Result<Retirement> {
        let scan = self.scan_leases()?;
        // A private start floor can wake the watcher. Only published protections
        // can authorize stopping a different root under the admission lock.
        let floor = scan
            .leases
            .iter()
            .filter_map(|l| l.lease.kept)
            .map(|k| k.floor)
            .max()
            .unwrap_or(0);
        let why = match watch.sample() {
            Ok(reading) => reading.breach(floor),
            Err(why) => Some(why),
        };
        match why {
            Some(why) => self.choose_retirement(caller, scan.leases.iter().map(|l| &l.lease), why),
            None => Ok(Retirement::Watching),
        }
    }

    fn choose_retirement<'a>(
        &self,
        caller: &Registration,
        leases: impl Iterator<Item = &'a Lease>,
        why: String,
    ) -> Result<Retirement> {
        let mut eligible: Vec<_> = leases
            .filter(|l| l.ticket.parent.is_none() && l.grant.order.is_some())
            .collect();
        eligible.sort_unstable_by_key(|l| std::cmp::Reverse(l.grant.order));
        for lease in eligible {
            let victim = lease.ticket.registration();
            let stoppable = match self.registered_launch(&victim) {
                Ok(launch) => self.stoppable(&victim, &launch),
                // Only its own launcher still knows that this run is there and can stop it.
                Err(_) => victim == *caller,
            };
            if !stoppable {
                continue;
            }
            return Ok(Retirement::Stopping {
                boot: super::boot_id()?.to_owned(),
                victim,
                why: format!("{LOW}: {why}"),
            });
        }
        Ok(Retirement::Watching)
    }

    /// Whether `launch` shows a run that has started, has not ended, and can be stopped.
    fn stoppable(&self, victim: &Registration, launch: &LaunchRecord) -> bool {
        matches!(
            crate::store::LaunchPhase::read(launch),
            crate::store::LaunchPhase::Started { .. }
        ) && self.launch_presence(launch) != Presence::Absent
            && launch.ack.as_deref().is_some_and(|ack| {
                !crate::launch::acknowledged_end(self, &victim.run, victim.seq, ack)
            })
            && self.can_retire_tree(victim, launch)
    }

    /// A committed retirement applies through the final acknowledgement even if the child exited
    /// normally before the launcher could send the first signal.
    pub(crate) fn retirement_for(&self, registration: &Registration) -> Result<Option<String>> {
        Ok(reason(&self.memory_state()?, registration))
    }

    /// Drive an orphaned retirement even if there are no other live launchers. The caller
    /// already holds admission. Only a polling caller can elect another run.
    pub(crate) fn recover_memory(&self, _: &super::Admission) -> Result<()> {
        self.check_pinned()?;
        self.step_retirement(None)?;
        Ok(())
    }

    /// Only a dead, positively identified supervisor permits signalling an orphan. A legacy
    /// slice without a supervisor or ownership proof can relinquish the election without a signal.
    fn takeover(&self, victim: &Registration) -> std::result::Result<Option<LaunchRecord>, ()> {
        let record = match self.retirement_record(victim) {
            Ok(Some(record)) => record,
            Ok(None) => return Ok(None),
            // Nothing says what is left of the run, so nothing here can signal it. Its starter's
            // lock says whether it is still being stopped. Once that is free, the lease keeps its
            // charge, and the decision ends, or it would hold back every later one.
            Err(_) => {
                return match super::liveness(&self.lease_path(&victim.run)) {
                    Liveness::Dead | Liveness::Gone => Ok(None),
                    _ => Err(()),
                };
            }
        };
        if record.supervisor.is_none()
            && record.slice_dir.is_some()
            && record.slice_ownership.unverified()
        {
            return Ok(Some(record));
        }
        match supervisor_running(&record) {
            Ok(false) => Ok(Some(record)),
            Ok(true) | Err(_) => Err(()),
        }
    }

    fn retirement_record(&self, victim: &Registration) -> Result<Option<LaunchRecord>> {
        let Some(lease) = self.read_lease(&self.lease_path(&victim.run))? else {
            return Ok(None);
        };
        if lease.ticket.seq != victim.seq {
            return Ok(None);
        }
        let record = self.registered_launch(victim)?;
        if self.launch_presence(&record) == Presence::Absent
            && match crate::store::LaunchPhase::read(&record) {
                crate::store::LaunchPhase::Ended { .. } => true,
                phase => matches!(
                    phase.unit(),
                    Some(fastgate_exec::isolation::handle::Handle::Slice { .. })
                ),
            }
        {
            return Ok(None);
        }
        Ok(Some(record))
    }

    fn can_retire_tree(&self, victim: &Registration, record: &LaunchRecord) -> bool {
        if record.slice_dir.is_some() {
            // A live legacy supervisor can still stop its own unit. After it dies, the
            // slice stays charged without retaining sole authority over later retirements.
            return !record.slice_ownership.unverified() || supervisor_running(record) == Ok(true);
        }
        self.can_retire_group(victim, record)
    }

    fn can_retire_group(&self, victim: &Registration, record: &LaunchRecord) -> bool {
        let Some((leader, _)) = record.group else {
            return false;
        };
        match supervisor_running(record) {
            Ok(true) => return true,
            Ok(false) => {}
            Err(_) => return false,
        }
        self.recorded_members(victim, record).is_ok_and(|known| {
            known
                .into_iter()
                .any(|anchor| group::anchor_alive(leader, anchor) == Ok(true))
        })
    }

    fn recorded_members(
        &self,
        victim: &Registration,
        record: &LaunchRecord,
    ) -> std::result::Result<BTreeMap<u32, u64>, String> {
        let ack = record
            .ack
            .as_deref()
            .ok_or("the launch has no acknowledgement")?;
        let child = crate::launch::acknowledged_process(self, victim, ack)?;
        let mut known = witness::anchors(&self.dir("launch").join(ack))?;
        known.extend(child);
        Ok(known)
    }

    fn retire_orphan(
        &self,
        victim: &Registration,
        record: &LaunchRecord,
    ) -> std::result::Result<Orphan, String> {
        self.retire_orphan_with(victim, record, |slice, owner| {
            slice.stop_owned(owner, true).is_ok()
        })
    }

    pub(crate) fn retire_orphan_with(
        &self,
        victim: &Registration,
        record: &LaunchRecord,
        stop_slice: impl FnOnce(&crate::scope::Slice, &crate::scope::SliceOwnership) -> bool,
    ) -> std::result::Result<Orphan, String> {
        if record.slice_dir.is_some() && record.slice_ownership.unverified() {
            return Ok(Orphan::UnverifiedTree);
        }
        match (&record.slice_dir, &record.slice, record.group) {
            (Some(dir), Some(name), _)
                if crate::scope::Slice::from_dir(dir).is_some_and(|s| s.name == *name) =>
            {
                let slice = crate::scope::Slice::from_dir(dir).expect("validated slice");
                Ok(if stop_slice(&slice, &record.slice_ownership) {
                    Orphan::Gone
                } else {
                    Orphan::Retiring
                })
            }
            (None, _, Some((leader, _))) => {
                let known = self.recorded_members(victim, record)?;
                let mut reached = false;
                // A fallback descendant may have left the group before its subreaper died.
                for (pid, born) in known {
                    reached |= procs::signal_identity(pid, born, Signal::KILL)?;
                }
                Ok(match self.launch_presence(record) {
                    Presence::Absent if !reached => Orphan::Gone,
                    Presence::Present if !reached => {
                        if group::has_live_members(leader)? {
                            Orphan::UnverifiedTree
                        } else {
                            Orphan::Gone
                        }
                    }
                    _ => Orphan::Retiring,
                })
            }
            _ => Err("the elected run has no verified tree".into()),
        }
    }

    /// Probe paths for this launch and its active claims before taking account admission.
    pub(crate) fn disk_observation(
        &self,
        registration: &Registration,
    ) -> Result<crate::disk::ProbeSet> {
        self.observe_start_disks(registration, &|_| true)
    }

    pub(crate) fn observe_start_disks(
        &self,
        registration: &Registration,
        includes_claim: &dyn Fn(&RunId) -> bool,
    ) -> Result<crate::disk::ProbeSet> {
        let scan = self.scan()?;
        let own: Vec<_> =
            crate::disk::policies_for(&scan.leases, registration, includes_claim).collect();
        if scan.leases.iter().any(|entry| {
            entry.lease.ticket.registration() == *registration
                && entry.lease.ticket.allocation_parent().is_some()
        }) {
            let peers: Vec<_> = scan.returned_tickets().collect();
            let reader = crate::disk::ProbeReader::default();
            let observed = crate::disk::ProbeSet::for_launch(
                &reader,
                own,
                scan.tickets
                    .iter()
                    .chain(&peers)
                    .filter_map(|t| t.disk.as_ref()),
            );
            return Ok(observed);
        }
        Ok(crate::disk::ProbeSet::observe(own))
    }

    /// Recheck a held lease before starting another producer inside it.
    pub(crate) fn resources_allow_start(
        &self,
        registration: &Registration,
        watch: &Watch,
        disk: &crate::disk::ProbeSet,
        inherited: bool,
    ) -> Result<()> {
        self.allow_captured_start(registration, watch, disk, inherited, &|_| true)
    }

    /// An abandoned registration still holds its grant. Authorize only
    /// retirement, with the same disk and memory floors as a new capture.
    pub fn authorize_service_stop(
        &self,
        owner: &Registration,
        key: &str,
        funding: Option<&Registration>,
        deadline: Option<std::time::Instant>,
        allow: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let payer = funding.unwrap_or(owner);
        let disk = self.observe_start_disks(payer, &|_| false)?;
        let _guard = self.admission_for_start(deadline)?;
        let scan = self.scan()?;
        let lease = scan
            .registered(payer)
            .filter(|live| funding.is_none() || live.lease.ticket.service_release())
            .ok_or_else(|| super::unknown(&owner.run, "missing cleanup reservation"))?;
        let record = self.registered_launch(owner)?;
        if !record.external_services.contains(key)
            || self.launch_presence(&record) != Presence::Absent
        {
            return Err(super::unknown(&owner.run, "cleanup authority changed"));
        }
        disk.check(crate::disk::policies_for(&scan.leases, payer, |_| false))?;
        self.start_floors(&Watch::for_lease(&lease.lease), &scan)?;
        crate::launch::check_time(deadline, None)?;
        allow()
    }

    pub(crate) fn allow_captured_start(
        &self,
        registration: &Registration,
        watch: &Watch,
        disk: &crate::disk::ProbeSet,
        inherited: bool,
        includes_claim: &dyn Fn(&RunId) -> bool,
    ) -> Result<()> {
        let scan = self.start_inventory(registration, inherited)?;
        self.check_held_child_capacity(&scan, registration)?;
        disk.check(crate::disk::policies_for(
            &scan.leases,
            registration,
            includes_claim,
        ))?;
        self.start_floors(watch, &scan)
    }

    pub(crate) fn assess_handoff(
        &self,
        registration: &Registration,
        watch: &Watch,
        disk: &crate::disk::ProbeSet,
    ) -> Result<super::reservation::Selection> {
        use super::reservation::{Move, Selection};

        let mut scan = self.start_inventory(registration, false)?;
        let mut selection = self.select_reservation(registration, disk, &mut scan)?;
        if selection.wait.is_some() {
            return Ok(selection);
        }
        let floors = disk
            .check(crate::disk::policies_for(
                &scan.leases,
                registration,
                |_| true,
            ))
            .and_then(|()| self.start_floors(watch, &scan));
        if let Err(d) = floors {
            if d.code.id != code::WOULD_WAIT.id {
                return Err(d);
            }
            selection = Selection {
                event: if self
                    .registered_launch(registration)?
                    .reservation
                    .is_some_and(|state| {
                        matches!(
                            state,
                            super::reservation::Reservation::Reserved
                                | super::reservation::Reservation::Reacquired
                        )
                    }) {
                    Some(Move::Return)
                } else {
                    None
                },
                wait: Some(d),
            };
        }
        Ok(selection)
    }

    fn start_inventory(&self, registration: &Registration, inherited: bool) -> Result<super::Scan> {
        if let Some(why) = self.retirement_for(registration)? {
            return Err(Box::new(Diagnostic::error(&code::FLOOR_BROKEN, why)));
        }
        if self.cancelled(registration)? {
            return Err(Box::new(Diagnostic::error(
                &code::CANCELLED,
                "the run was cancelled",
            )));
        }
        let scan = self.scan()?;
        if inherited {
            self.verify_inherited(&scan, registration)?;
        }
        Ok(scan)
    }

    fn start_floors(&self, watch: &Watch, scan: &super::Scan) -> Result<()> {
        let kept = scan.leases.iter().filter_map(|l| l.lease.kept);
        let floor = kept.map(|k| k.floor).max().unwrap_or(0).max(watch.floor);
        let (available, pressure) = match watch.fixed_reading() {
            Some(reading) => {
                let reading = reading.map_err(memory_wait)?;
                (reading.available, reading.full10)
            }
            None => (
                watch.available().map_err(memory_wait)?,
                self.start_pressure(std::path::Path::new(crate::machine::MEMORY_PSI))?,
            ),
        };
        crate::launch::start_block(available, floor, pressure)
            .map_or(Ok(()), |why| Err(memory_wait(why)))
    }

    fn start_pressure(&self, file: &std::path::Path) -> Result<Option<f64>> {
        let observed = crate::machine::pressure(file, "full").map_err(|d| memory_wait(d.cause))?;
        self.observe_pressure_from(file, observed)?;
        Ok(observed)
    }

    /// Publish a reading during admission or an active watch as well as at launch. This makes
    /// the requirement available to fresh processes on this boot.
    pub(crate) fn observe_pressure(&self, observed: Option<f64>) -> Result<()> {
        self.observe_pressure_from(std::path::Path::new(crate::machine::MEMORY_PSI), observed)
    }

    fn observe_pressure_from(&self, file: &std::path::Path, observed: Option<f64>) -> Result<()> {
        let marker = self.root().join(PSI_SEEN);
        let boot = super::boot_id()?.as_bytes();
        let current = match read_small(&marker)? {
            Some(stamp) if stamp == boot => PressureAvailability::Required,
            _ => PressureAvailability::Optional,
        };
        match (current, observed) {
            (PressureAvailability::Optional, Some(_)) => {
                let _ = fastgate_base::fs::atomic::write(&marker, boot)?;
                Ok(())
            }
            (PressureAvailability::Required, None) => Err(memory_wait(format!(
                "{} disappeared after providing a memory pressure reading",
                file.display()
            ))),
            _ => Ok(()),
        }
    }

    fn memory_state(&self) -> Result<Retirement> {
        let path = self.root.join(FILE);
        let Some(value) = crate::records::read::<Retirement>(&path)? else {
            return Ok(Retirement::Watching);
        };
        if let Some((boot, _, _)) = value.victim()
            && boot != super::boot_id()?
        {
            return Ok(Retirement::Watching);
        }
        Ok(value)
    }

    fn write_memory_state(&self, state: &Retirement) -> Result<()> {
        let path = self.root.join(FILE);
        let text = crate::records::encode(&path, state, "written")?;
        let _ = fastgate_base::fs::atomic::write(&path, &text)?;
        Ok(())
    }
}

fn supervisor_running(record: &LaunchRecord) -> std::result::Result<bool, String> {
    let (pid, born) = record
        .supervisor
        .ok_or("the launch has no supervisor identity")?;
    procs::running(pid, born)
}

fn reason(state: &Retirement, registration: &Registration) -> Option<String> {
    let (_, victim, why) = state.victim()?;
    (victim == registration).then(|| why.to_owned())
}

fn memory_wait(why: String) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::WOULD_WAIT,
        format!("{}{why}", not_started()),
    ))
}

fn not_started() -> String {
    format!("{LOW}: new work did not start because ")
}

/// What the machine lacks, from the cause of a start that has to wait.
pub(crate) fn lacking(cause: &str) -> &str {
    cause.strip_prefix(&not_started()).unwrap_or(cause)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
