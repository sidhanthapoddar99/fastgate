//! Setting aside what dead runs left. Under the admission lock only files move: a dead lease goes to
//! `retired/`, its slice is written to `cleanup/` before that, and dead tickets go. Stopping slices
//! and pruning old files call `systemctl` and list folders, so they run after the lock is released,
//! where a stalled user manager or a week of retired runs delays nobody's admission. A cleanup that
//! fails stays in `cleanup/` and is tried again.

use super::entries::{is_json, remove};
use super::{Admission, LaunchPhase, LaunchRecord, Store, io};
use crate::machine::units::systemd::scope::name;
use crate::scope::{Slice, SliceOwnership};
use fastgate_base::RunId;
use fastgate_base::fs::dir::Dir;
use fastgate_base::fs::file::FileId;
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::isolation::handle::Handle;
use fastgate_exec::isolation::stop::StopStep;
use fastgate_schedule::model::Registration;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(crate) mod orphan;
// Presence on this boot reads the slice or group a record names, which only Linux checks.
#[cfg(all(test, target_os = "linux"))]
mod roundtrip;

/// How the name of a file ends that a run's starter hands the processes it starts.
pub(crate) const HANDED: &str = ".plan";

/// Whether a file of the queue called `name` is what one of fastgate's processes hands another. No
/// person reads it, and it can hold what a person set.
pub fn is_handed(name: &str) -> bool {
    name.ends_with(HANDED)
}

/// How often old files are pruned, once a sweep left none.
const PRUNE_EVERY_MS: u64 = 3_600_000;
/// How long a retired lease is kept. It proves that a run ended, which the clean-up after a crash
/// asks for, and that comes with the next run that uses the same service.
const RETIRED_KEEP_MS: u64 = 7 * 24 * 3_600_000;
/// How many files of retired leases are kept at most. On a machine that ends more runs than this in
/// a week, the next run that cleans up after a crash comes sooner too.
const RETIRED_MOST: usize = 10_000;
/// How long a retired lease is kept however many there are, because another process may just now ask
/// for the end of its run.
const JUST_ENDED_MS: u64 = 3_600_000;
/// How long a hidden file a writer left behind is kept: far longer than any write takes.
const LEFTOVER_KEEP_MS: u64 = 3_600_000;

/// A slice to stop, `cleanup/<slice>.json`. Its fields are the slice's handle, written flat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    slice: String,
    dir: PathBuf,
    boot_id: String,
    #[serde(default)]
    ownership: crate::scope::SliceOwnership,
}

impl Pending {
    /// The cleanup entry for the slice `unit` names, on the boot `boot_id`; `None` for a unit that
    /// is not a named slice, which no cleanup entry holds.
    fn of(unit: &Handle, boot_id: String) -> Option<Self> {
        match unit {
            Handle::Slice {
                unit,
                dir,
                ownership,
            } if !unit.is_empty() => Some(Self {
                slice: unit.clone(),
                dir: dir.clone(),
                boot_id,
                ownership: ownership.clone(),
            }),
            _ => None,
        }
    }

    /// The handle of the slice this entry names.
    fn handle(&self) -> Handle {
        Handle::Slice {
            unit: self.slice.clone(),
            dir: self.dir.clone(),
            ownership: self.ownership.clone(),
        }
    }
}

/// Pre-submission claims use a sidecar that a format-1 cleaner leaves alone. The
/// ordinary launch record remains readable and can be reclaimed by either version.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MonitorClaim {
    registration: Registration,
    pending: Pending,
}

impl MonitorClaim {
    fn impossible_submission(&self, record: &LaunchRecord, ack: &str) -> bool {
        let pending = &self.pending;
        // StartTransientUnit receives this exact name. An overlong unit cannot be queued,
        // even if the client lost the reply. Any evidence of attachment overrides this proof.
        name::impossible(&pending.slice)
            && pending.ownership == SliceOwnership::submitting(ack)
            && pending.dir.starts_with(crate::machine::CGROUP_ROOT)
            && Slice::from_dir(&pending.dir).is_some_and(|slice| slice.name == pending.slice)
            && record.awaiting_attachment()
            && record.boot_id.as_deref() == Some(pending.boot_id.as_str())
            && record.registered == Some(self.registration.seq)
            && record.slice.is_none()
            && record.slice_dir.is_none()
            && record.scope.is_none()
            && record.slice_ownership.unverified()
            && record.supervisor.is_none()
            && record.group.is_none()
    }
}

impl Store {
    /// Sets the dead entries aside. Only under the admission lock, so no entry being written is
    /// mistaken for a dead one.
    pub fn reclaim(&self, _: &Admission, dead: &[PathBuf]) -> fastgate_diag::Result<()> {
        let leases = self.dir("leases");
        let mut witnesses = std::collections::BTreeSet::new();
        for path in dead {
            let lease = path.parent() == Some(leases.as_path()) && is_json(path);
            let Some(name) = path.file_name().filter(|_| lease) else {
                remove(path)?;
                continue;
            };
            if let Some(ack) = self.pend_launch(path)? {
                witnesses.insert(ack);
            }
            // A child's CPU stays in its parent's count, and a service that holds no threads was
            // never counted as a lease, so neither spoils a reading when it ends.
            let uncounted = |lease: fastgate_schedule::model::Lease| {
                lease.ticket.parent.is_some() || lease.grant.threads == 0
            };
            if !self.read_lease(path).ok().flatten().is_some_and(uncounted) {
                self.forget_cpu()?;
            }
            let to = self.dir("retired").join(name);
            std::fs::rename(path, &to).map_err(|e| io(path, "retired", &e))?;
            // Nobody reads how far the command of an ended run got.
            let _ = std::fs::remove_file(path.with_extension("run"));
            self.drop_handed(&path.with_extension(""));
            let _ = std::fs::File::options()
                .write(true)
                .open(&to)
                .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        self.drop_unused_witnesses(witnesses);
        Ok(())
    }

    /// Removes each witness folder in `acks` that no remaining lease's launch record still names.
    /// A parent lease and its supplemental claims share one witness folder, so reclaiming the
    /// parent first keeps the witness in place until its claims are also retired.
    fn drop_unused_witnesses(&self, acks: std::collections::BTreeSet<String>) {
        if acks.is_empty() {
            return;
        }
        let mut referenced = std::collections::BTreeSet::new();
        let entries = std::fs::read_dir(self.dir("leases")).into_iter().flatten();
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.extension().is_none_or(|ext| ext != "run") {
                continue;
            }
            let Some(run) = super::run_of(&path) else {
                continue;
            };
            match self.launch_record(&run) {
                Ok(Some(record)) => {
                    if let Some(ack) = record.witness_ack() {
                        referenced.insert(ack.to_owned());
                    }
                }
                Ok(None) => {}
                Err(_) => return,
            }
        }
        for ack in acks {
            if !referenced.contains(&ack) {
                let witness = crate::machine::witness::witness_dir(&self.dir("launch").join(&ack));
                let _ = std::fs::remove_dir_all(witness);
            }
        }
    }

    /// Removes what the starter of the run at `lease`, its file's path without the ending, handed
    /// its processes, because it can hold what a person set. The other files stay as evidence.
    fn drop_handed(&self, lease: &Path) {
        let Some(run) = lease.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        let entries = std::fs::read_dir(self.dir("launch")).into_iter().flatten();
        for file in entries.flatten().map(|entry| entry.path()) {
            let name = file.file_name().and_then(|name| name.to_str());
            let of_the_run = |name: &str| name.split('+').next() == Some(run) && is_handed(name);
            if name.is_some_and(of_the_run) {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    /// Schedule unfinished slice cleanup while retaining the active leases.
    pub(crate) fn schedule_retirement(
        &self,
        a: &Admission,
        paths: &[PathBuf],
    ) -> fastgate_diag::Result<()> {
        for path in paths {
            if let Some(lease) = self.read_lease(path)? {
                let registration = lease.ticket.registration();
                let record = self.registered_launch(&registration)?;
                if record.pending_creation() {
                    self.ensure_pending_monitor(a, &registration, &record)?;
                } else {
                    self.pend_record(record)?;
                }
            }
        }
        Ok(())
    }

    fn ensure_pending_monitor(
        &self,
        a: &Admission,
        registration: &Registration,
        record: &super::LaunchRecord,
    ) -> fastgate_diag::Result<()> {
        let Some(ack) = record
            .ack
            .as_deref()
            .filter(|ack| valid_monitor_ack(&registration.run, ack))
        else {
            return Ok(());
        };
        if self.pending_monitor(&registration.run, record)?.is_some() {
            return Ok(());
        }
        if let Some(slice) = record
            .slice_dir
            .as_deref()
            .and_then(Slice::from_dir)
            .filter(|slice| record.slice.as_deref() == Some(&slice.name))
        {
            self.claim_monitor(a, registration, ack, &slice, record.slice_ownership.clone())?;
        }
        Ok(())
    }

    /// Schedules the cleanup of the unit `path`'s launch record names, and gives the
    /// acknowledgement of its witness folder when the record names one.
    fn pend_launch(&self, path: &Path) -> fastgate_diag::Result<Option<String>> {
        let run = super::run_of(path).ok_or_else(|| {
            io(
                path,
                "retired",
                &std::io::Error::other("a lease has no valid run ID"),
            )
        })?;
        let record = self
            .launch_record(&run)?
            .ok_or_else(|| super::unknown(&run, "the launch record disappeared before cleanup"))?;
        let witness = record.witness_ack().map(str::to_owned);
        self.pend_record(record)?;
        Ok(witness)
    }

    fn pend_record(&self, record: super::LaunchRecord) -> fastgate_diag::Result<()> {
        if record.on_this_boot()?
            && let Some(unit) = LaunchPhase::read(&record).unit()
            && let Some(pending) = Pending::of(unit, super::boot_id()?.to_owned())
        {
            self.pend(&pending)?;
        }
        Ok(())
    }

    pub(crate) fn claim_monitor(
        &self,
        _: &Admission,
        registration: &Registration,
        ack: &str,
        slice: &Slice,
        ownership: SliceOwnership,
    ) -> fastgate_diag::Result<()> {
        self.write_monitor(registration, ack, slice, ownership)
    }

    /// Save a definitive spawn failure while the same starter still holds its lease flock.
    /// There can be no launcher yet and the cleaner cannot act on this claim until release.
    pub(crate) fn record_unsubmitted(
        &self,
        lease: &super::LeaseFile,
        registration: &Registration,
        ack: &str,
        slice: &Slice,
    ) -> fastgate_diag::Result<()> {
        if lease.path() != self.lease_path(&registration.run) {
            return Err(super::unknown(
                &registration.run,
                "its starter owns a different lease",
            ));
        }
        self.launch_for_ack(registration, ack)?;
        self.write_monitor(registration, ack, slice, SliceOwnership::claim(ack))
    }

    fn write_monitor(
        &self,
        registration: &Registration,
        ack: &str,
        slice: &Slice,
        ownership: SliceOwnership,
    ) -> fastgate_diag::Result<()> {
        let (path, bytes) = self.monitor_update(registration, ack, slice, ownership)?;
        Self::write_cleanup_bytes(&path, &bytes)
    }

    pub(crate) fn monitor_update(
        &self,
        registration: &fastgate_schedule::model::Registration,
        ack: &str,
        slice: &Slice,
        ownership: crate::scope::SliceOwnership,
    ) -> fastgate_diag::Result<(PathBuf, Vec<u8>)> {
        let path = self.monitor_claim_path(ack);
        let claim = MonitorClaim {
            registration: registration.clone(),
            pending: Pending {
                slice: slice.name.clone(),
                dir: slice.dir(),
                boot_id: super::boot_id()?.to_owned(),
                ownership,
            },
        };
        let bytes = crate::records::encode(&path, &claim, "written")?;
        Ok((path, bytes))
    }

    pub(crate) fn confirm_monitor(&self, _: &Admission, ack: &str) -> fastgate_diag::Result<()> {
        remove(&self.monitor_claim_path(ack))
    }

    /// The claim of a launch that was submitted and has not been settled.
    pub(crate) fn pending_monitor(
        &self,
        run: &RunId,
        record: &super::LaunchRecord,
    ) -> fastgate_diag::Result<Option<SliceOwnership>> {
        let (Some(seq), Some(ack)) = (record.registered, record.ack.as_deref()) else {
            return Ok(None);
        };
        if !valid_monitor_ack(run, ack) {
            return Err(super::unknown(
                run,
                "its monitor acknowledgement is invalid",
            ));
        }
        let path = self.monitor_claim_path(ack);
        let Some(claim) = read_monitor(&path)? else {
            return Ok(None);
        };
        if claim.registration.run != *run || claim.registration.seq != seq {
            return Err(super::unknown(
                run,
                "its monitor claim belongs to another registration",
            ));
        }
        Ok(Some(claim.pending.ownership)
            .filter(|owned| !matches!(owned, SliceOwnership::Claimed { .. })))
    }

    fn monitor_claim_path(&self, ack: &str) -> PathBuf {
        self.dir("cleanup").join(format!("{ack}.monitor"))
    }

    fn pend(&self, p: &Pending) -> fastgate_diag::Result<()> {
        self.write_cleanup(&self.dir("cleanup").join(format!("{}.json", p.slice)), p)
    }

    /// Publish the cleanup record by rename so a reader sees it whole.
    fn write_cleanup(&self, path: &Path, record: &impl Serialize) -> fastgate_diag::Result<()> {
        let bytes = crate::records::encode(path, record, "written")?;
        Self::write_cleanup_bytes(path, &bytes)
    }

    fn write_cleanup_bytes(path: &Path, bytes: &[u8]) -> fastgate_diag::Result<()> {
        let tmp = path.with_file_name(format!(
            ".pend-{}-{:x}-{:x}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id(),
            now_ms()
        ));
        std::fs::write(&tmp, bytes).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            io(path, "written", &e)
        })
    }

    /// Stops the slices dead runs left and prunes old files once an hour. A sweep that left old files
    /// is not the last one of its hour: the next grant goes on with them, so however many runs end,
    /// more go than come. The bounded sweep is serialized by the `pruned` stamp outside admission.
    pub fn cleanup(&self) {
        let Some(stamp) = self.cleaner() else {
            return;
        };
        let Some(mut state) = CleanState::read(stamp.file()) else {
            return;
        };
        let folder = self.dir("cleanup");
        let Ok(records) = super::entries::list_where(&folder, |p| is_json(p) || is_monitor(p))
        else {
            return;
        };
        let start = records
            .partition_point(|p| p.file_name().is_some_and(|n| n <= state.cursor.as_os_str()));
        for path in records
            .iter()
            .cycle()
            .skip(start)
            .take(STOPS_PER_SWEEP.min(records.len()))
        {
            self.cleanup_one(path);
            if let Some(name) = path.file_name() {
                state.cursor = name.to_owned();
            }
        }
        if now_ms().saturating_sub(state.pruned) >= PRUNE_EVERY_MS && self.prune() {
            state.pruned = now_ms();
        }
        state.write(stamp.file());
    }

    fn cleanup_one(&self, path: &Path) {
        if is_monitor(path) {
            if let Ok(Some(claim)) = read_monitor(path) {
                let _ = self.cleanup_monitor(path, &claim.registration);
            }
        } else if let Ok(Some(bytes)) = super::open::read_small(path)
            && let Ok(pending) = serde_json::from_slice::<Pending>(&bytes)
        {
            self.retire_pending(path, &pending);
        }
    }

    /// Retires what `registration`'s unstarted launch left, or says why it is not proved gone.
    fn cleanup_monitor(&self, path: &Path, registration: &Registration) -> Result<(), String> {
        let Some(ack) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|ack| valid_monitor_ack(&registration.run, ack))
        else {
            return Ok(());
        };
        let record = self
            .unlocked_monitor(registration, ack)
            .map_err(|fault| fault.cause)?;
        // Re-read the phase after confirming the starter's flock is gone. The first read
        // may have preceded promotion to Submitting.
        let Some(claim) = read_monitor(path)
            .map_err(|fault| fault.cause)?
            .filter(|claim| claim.registration == *registration)
        else {
            return Ok(());
        };
        let impossible = record
            .as_ref()
            .is_some_and(|record| claim.impossible_submission(record, ack));
        let mut pending = &claim.pending;
        let confirmed;
        if let Some(record) = record {
            if matches!(
                record.slice_ownership,
                crate::scope::SliceOwnership::Owned { .. }
            ) {
                // Attachment published the verified tree but did not unlink the claim.
                let _ = remove(path);
                return Ok(());
            }
            if record.pending_creation()
                && !matches!(
                    pending.ownership,
                    crate::scope::SliceOwnership::Owned { .. }
                )
                && record.slice.as_deref() == Some(&pending.slice)
                && record.slice_dir.as_ref() == Some(&pending.dir)
            {
                confirmed = Pending {
                    ownership: record.slice_ownership,
                    ..claim.pending.clone()
                };
                pending = &confirmed;
            }
        }
        if !impossible {
            self.retire_monitor(path, registration, pending)?;
        }
        self.finish_monitor_cleanup(path, registration, ack, None);
        Ok(())
    }

    /// Settles a cancelled launch when its starter has left and its exact charge can be retired.
    /// A running starter that still holds the lease reads the mark itself. Manager calls run
    /// outside the admission lock.
    pub(crate) fn recover_cancelled_start(
        &self,
        registration: &Registration,
    ) -> fastgate_diag::Result<()> {
        let path = self.lease_path(&registration.run);
        let same_lease = || {
            self.read_lease(&path)
                .map(|lease| lease.filter(|lease| lease.ticket.registration() == *registration))
        };
        let record = {
            let _admission = self.admission()?;
            let Some(lease) = same_lease()? else {
                return Ok(());
            };
            let attended = super::liveness(&path) != super::Liveness::Dead
                && crate::machine::procs::starter_runs(&lease.ticket.who);
            if attended || !self.cancelled(registration)? {
                return Ok(());
            }
            self.registered_launch(registration)?
        };
        let mut unproved = None;
        if record.awaiting_attachment()
            && let Some(ack) = record.ack.as_deref()
            && valid_monitor_ack(&registration.run, ack)
        {
            let monitor = self.monitor_claim_path(ack);
            if let Some(claim) = self.confirmed_create_gone(&monitor, registration, ack) {
                // This observation sends no manager command and leaves the monitor untouched
                // until it can recheck the exact registration under the admission lock.
                self.finish_monitor_cleanup(&monitor, registration, ack, Some(&claim));
            } else if let Some(_cleaner) = self.cleaner_waiting() {
                unproved = self.cleanup_monitor(&monitor, registration).err();
            }
        }
        let admission = self.admission()?;
        if same_lease()?.is_none() {
            return Ok(());
        }
        match self.lease_liveness(&path) {
            super::Liveness::Dead => self.reclaim(&admission, std::slice::from_ref(&path)),
            super::Liveness::Gone => Ok(()),
            _ => Err(Box::new(Diagnostic::error(
                &code::SIGNAL_FAILED,
                format!(
                    "run {} is marked cancelled before launch and its lease remains charged until retirement is proved{}",
                    registration.run,
                    unproved.map_or(String::new(), |why| format!(": {why}"))
                ),
            ))),
        }
    }

    fn confirmed_create_gone(
        &self,
        path: &Path,
        registration: &Registration,
        ack: &str,
    ) -> Option<MonitorClaim> {
        let claim = read_monitor(path).ok()??;
        let pending = &claim.pending;
        (claim.registration == *registration
            && pending.dir.starts_with(crate::machine::CGROUP_ROOT)
            && Slice::from_dir(&pending.dir)
                .filter(|slice| slice.name == pending.slice)
                .is_some_and(|slice| slice.created_gone(&pending.ownership, ack)))
        .then_some(claim)
    }

    fn retire_monitor(
        &self,
        path: &Path,
        registration: &Registration,
        pending: &Pending,
    ) -> Result<(), String> {
        if matches!(pending.ownership, SliceOwnership::Claimed { .. })
            || pending.boot_id != super::boot_id().map_err(|fault| fault.cause)?
        {
            return Ok(());
        }
        let Some(slice) = Slice::from_dir(&pending.dir).filter(|slice| slice.name == pending.slice)
        else {
            return Err("its claim names no slice of the queue".into());
        };
        let SliceOwnership::Submitting { claim } = &pending.ownership else {
            return slice
                .stop_owned(&pending.ownership, true)
                .map_err(|fault| fault.to_string());
        };
        // Once bound, save that proof before trying to retire it, so a lost Stop reply can be
        // checked on the next sweep.
        let Some(owned) = slice.settle_submission(claim)? else {
            return Ok(());
        };
        let claim = MonitorClaim {
            registration: registration.clone(),
            pending: Pending {
                ownership: owned,
                ..pending.clone()
            },
        };
        self.write_cleanup(path, &claim)
            .map_err(|fault| fault.cause)?;
        slice
            .stop_owned(&claim.pending.ownership, false)
            .map_err(|fault| fault.to_string())
    }

    fn unlocked_monitor(
        &self,
        registration: &Registration,
        ack: &str,
    ) -> fastgate_diag::Result<Option<super::LaunchRecord>> {
        let path = self.lease_path(&registration.run);
        let Some(lease) = self.read_lease(&path)? else {
            return Ok(None);
        };
        if lease.ticket.registration() != *registration {
            return Ok(None);
        }
        // The launcher's gate cannot attach once the starter gives up its flock.
        if super::liveness(&path) != super::Liveness::Dead {
            return Err(super::unknown(
                &registration.run,
                "its starter, or the starter's request to systemd, has not ended",
            ));
        }
        self.launch_for_ack(registration, ack).map(Some)
    }

    fn finish_monitor_cleanup(
        &self,
        path: &Path,
        registration: &Registration,
        ack: &str,
        expected: Option<&MonitorClaim>,
    ) {
        let Ok(a) = self.admission() else {
            return;
        };
        if let Some(expected) = expected
            && !read_monitor(path).is_ok_and(|claim| claim.as_ref() == Some(expected))
        {
            return;
        }
        match self.unlocked_monitor(registration, ack) {
            Ok(Some(record)) if record.supervisor.is_none() && record.group.is_none() => {
                let _ = self.finish_unstarted(&a, registration, ack);
            }
            Ok(None) => {
                let _ = remove(path);
            }
            _ => {}
        }
    }

    fn retire_pending(&self, path: &Path, pending: &Pending) {
        if self.pending_retired(pending) {
            let _ = remove(path);
        }
    }

    fn pending_retired(&self, pending: &Pending) -> bool {
        let Ok(boot) = super::boot_id() else {
            return false;
        };
        pending.boot_id != boot || super::stop_recorded(&pending.handle(), StopStep::Hard).is_ok()
    }

    /// Try the verified retention cleanup once before a disk-blocked run queues.
    pub(crate) fn prune_for_space(&self) {
        if let Some(_stamp) = self.cleaner() {
            self.prune();
        }
    }

    /// [`Self::cleaner`], waiting a while for another process that cleans now.
    fn cleaner_waiting(&self) -> Option<fastgate_base::fs::flock::FileLock> {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let lock = self.cleaner();
            if lock.is_some() || std::time::Instant::now() >= end {
                return lock;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// The `pruned` stamp, locked by this process, or `None` when another process cleans now or
    /// the stamp cannot be opened.
    fn cleaner(&self) -> Option<fastgate_base::fs::flock::FileLock> {
        let file =
            fastgate_base::fs::flock::open_lock_file_nonblocking(&self.root.join("pruned")).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        fastgate_base::fs::flock::FileLock::try_exclusive(file).ok()
    }

    /// Removes old retired leases, the acknowledgements, witnesses and logs of runs whose lease is
    /// gone, and hidden files writers left behind. Every folder is opened through the folder above
    /// it, never through a link, and must be the folder the queue pinned when it opened, so nothing
    /// outside the queue is ever removed. `false` when it stopped at [`REMOVALS_PER_FOLDER`]
    /// somewhere, so there may be more to remove.
    fn prune(&self) -> bool {
        let Ok(root) = open_pinned(None, &self.root, self.pinned("")) else {
            return true;
        };
        let mut done = true;
        // A folder that cannot be read is left for an hour, as one that has nothing to remove.
        let mut pruned = |all: std::io::Result<bool>| done &= all.unwrap_or(true);
        let leases = open_pinned(Some(&root), Path::new("leases"), self.pinned("leases"));
        let run_gone = |name: &[u8]| {
            let Ok(leases) = &leases else { return false };
            let Some(run) = name
                .split(|b| *b == b'+')
                .next()
                .filter(|_| name.contains(&b'+'))
            else {
                // A name from before runs were named in it: kept until it is old.
                return true;
            };
            let lease = format!("{}.json", String::from_utf8_lossy(run));
            // Only absence in the verified lease directory permits deleting evidence.
            matches!(
                leases.entry_id(&lease),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
        };
        let live = |dir: &str| open_pinned(Some(&root), Path::new(dir), self.pinned(dir));
        pruned(live("retired").and_then(|fd| prune_retired(&fd)));
        for dir in ["leases", "tickets", "cancel", "cleanup"] {
            pruned(live(dir).and_then(|fd| prune_dir(&fd, true, &|_| true)));
        }
        if let Ok(fd) = live("launch") {
            pruned(prune_dir(&fd, false, &run_gone));
            pruned(prune_witnesses(&fd, &run_gone));
        }
        if let Ok(kept) = open_pinned(None, self.kept(), self.kept_pinned()) {
            let kept = |dir: &str| open_pinned(Some(&kept), Path::new(dir), None);
            pruned(kept("output").and_then(|fd| prune_dir(&fd, false, &run_gone)));
            pruned(kept("peaks").and_then(|fd| prune_folders(&fd)));
        }
        done
    }
}

fn read_monitor(path: &Path) -> fastgate_diag::Result<Option<MonitorClaim>> {
    crate::records::read(path)
}

fn valid_monitor_ack(run: &RunId, ack: &str) -> bool {
    ack.strip_prefix(run.as_str())
        .is_some_and(|suffix| suffix.starts_with('+'))
        && Path::new(ack).file_name().and_then(|name| name.to_str()) == Some(ack)
}

fn is_monitor(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "monitor")
}

/// How many dead runs' slices one sweep stops.
const STOPS_PER_SWEEP: usize = 16;
/// How many files one sweep removes from one folder.
const REMOVALS_PER_FOLDER: usize = 512;

/// The prune stamp also remembers the last attempted cleanup, so unreadable entries never
/// hold the first places of every sweep. An older stamp had only the prune time.
struct CleanState {
    pruned: u64,
    cursor: std::ffi::OsString,
}

impl CleanState {
    fn read(stamp: &std::fs::File) -> Option<Self> {
        let bytes =
            fastgate_base::bounded_io::bytes(stamp, 512, fastgate_base::bounded_io::READ_TIMEOUT)
                .ok()?;
        let mut lines = std::str::from_utf8(&bytes).ok()?.lines();
        let pruned = lines
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let cursor = lines.next().unwrap_or_default().into();
        Some(Self { pruned, cursor })
    }

    fn write(&self, mut stamp: &std::fs::File) {
        use std::io::{Seek, Write};
        let text = format!("{}\n{}\n", self.pruned, self.cursor.to_string_lossy());
        let _ = stamp
            .set_len(0)
            .and_then(|()| stamp.rewind())
            .and_then(|()| stamp.write_all(text.as_bytes()));
    }
}

/// Opens the folder `name` under `at`, or at the path `name` with no `at`, never through a link,
/// and checks it is `pin` when one is given: the folder the queue pinned when it opened.
fn open_pinned(at: Option<&Dir>, name: &Path, pin: Option<FileId>) -> std::io::Result<Dir> {
    let dir = match at {
        Some(at) => at.open_in(name.to_str().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "the name is not Unicode")
        })?)?,
        None => Dir::open(name)?,
    };
    match pin {
        Some(pin) if dir.id()? != pin => Err(std::io::Error::other(
            "the folder is not the one the queue pinned",
        )),
        _ => Ok(dir),
    }
}

/// Prunes the hidden leftovers in each folder inside `dir`, such as one project's peaks, and
/// keeps every record. Returns as [`prune_dir`] does.
fn prune_folders(dir: &Dir) -> std::io::Result<bool> {
    let mut done = true;
    for name in dir.names()? {
        if let Ok(fd) = open_pinned(Some(dir), Path::new(&name), None) {
            done &= prune_dir(&fd, true, &|_| true).unwrap_or(true);
        }
    }
    Ok(done)
}

/// Removes from the folder `fd` of retired leases what is too old, and the oldest past
/// [`RETIRED_MOST`]. The name of a run says when it was made, so only what may go is looked at, and
/// not each of thousands of files. Returns as [`prune_dir`] does.
fn prune_retired(fd: &Dir) -> std::io::Result<bool> {
    let now = now_ms();
    let made = |name: String| (RunId::made_ms(&name).unwrap_or(0), name);
    let mut files: Vec<_> = fd.names()?.into_iter().map(made).collect();
    files.sort_unstable();
    let over = files.len().saturating_sub(RETIRED_MOST);
    let mut removed = 0;
    for (nth, (made, name)) in files.iter().enumerate() {
        let keep_ms = if nth < over {
            JUST_ENDED_MS
        } else {
            RETIRED_KEEP_MS
        };
        // A run ends after it was made, so no file from here on is old enough.
        if now.saturating_sub(*made) <= keep_ms {
            break;
        }
        if is_old(fd, name, now, keep_ms) && fd.remove(name).is_ok() {
            removed += 1;
        }
        if removed == REMOVALS_PER_FOLDER {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the entry `name` of `fd` is a plain file that was last written over `keep_ms` before
/// `now`.
fn is_old(fd: &Dir, name: &str, now: u64, keep_ms: u64) -> bool {
    fd.entry(name).is_ok_and(|entry| {
        let mtime_ms = (entry.modified_secs as u64).saturating_mul(1000);
        entry.plain_file && now.saturating_sub(mtime_ms) > keep_ms
    })
}

/// Removes the old witness folders in the launch folder `fd` whose run `may_go` says is gone. A
/// starter that died before its run was known to have started leaves one that no lease names. Only
/// a folder that holds plain files goes, and each is reached relative to the folder above it.
/// Returns as [`prune_dir`] does.
fn prune_witnesses(fd: &Dir, may_go: &dyn Fn(&[u8]) -> bool) -> std::io::Result<bool> {
    let old = |name: &String| {
        fd.entry(name).is_ok_and(|entry| {
            let mtime_ms = (entry.modified_secs as u64).saturating_mul(1000);
            now_ms().saturating_sub(mtime_ms) > RETIRED_KEEP_MS
        })
    };
    let names = fd.names()?.into_iter().filter(|name| {
        crate::machine::witness::is_witness(name) && may_go(name.as_bytes()) && old(name)
    });
    let mut removed = 0;
    for name in names.take(REMOVALS_PER_FOLDER) {
        let Ok(folder) = open_pinned(Some(fd), Path::new(&name), None) else {
            continue;
        };
        // One that cannot be listed keeps its files, and the others still go.
        for file in folder.names().unwrap_or_default() {
            let _ = folder.remove(&file);
        }
        drop(folder);
        removed += usize::from(fd.remove_folder(&name).is_ok());
    }
    Ok(removed < REMOVALS_PER_FOLDER)
}

/// Removes old files in the folder `fd`, each looked at and removed relative to it, so a link
/// planted anywhere cannot point the prune outside the queue. With `keep_json`, only hidden
/// leftovers go; otherwise a file goes when it is old and `may_go` allows it. `false` when it
/// stopped at [`REMOVALS_PER_FOLDER`], so there may be more.
fn prune_dir(fd: &Dir, keep_json: bool, may_go: &dyn Fn(&[u8]) -> bool) -> std::io::Result<bool> {
    let now = now_ms();
    let mut names = Vec::new();
    for name in fd.names()? {
        let bytes = name.as_bytes();
        let hidden = bytes.starts_with(b".");
        let keep_ms = if hidden {
            LEFTOVER_KEEP_MS
        } else if keep_json || !may_go(bytes) {
            continue;
        } else {
            RETIRED_KEEP_MS
        };
        if is_old(fd, &name, now, keep_ms) {
            names.push(name);
        }
        if names.len() >= REMOVALS_PER_FOLDER {
            break;
        }
    }
    let removed = names.iter().filter(|name| fd.remove(name).is_ok()).count();
    Ok(removed < REMOVALS_PER_FOLDER)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn age(path: &Path, ms: u64) {
        let when = std::time::SystemTime::now() - std::time::Duration::from_millis(ms);
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|f| f.set_modified(when))
            .expect("aged");
    }

    fn old_file(path: &Path) {
        std::fs::write(path, b"{}").expect("write");
        age(path, RETIRED_KEEP_MS + 1_000);
    }

    /// A launcher makes its witness folder before its run is known to have started, so a starter
    /// that dies there leaves one that no lease ever names.
    #[test]
    fn the_prune_removes_a_witness_folder_that_no_lease_names() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let folder = |run: &str, old: bool| {
            let ack = store.dir("launch").join(format!("{run}+1.ack"));
            let path = crate::machine::witness::witness_dir(&ack);
            std::fs::create_dir(&path).expect("dir");
            let file = crate::machine::witness::witness_file(&ack);
            std::fs::write(&file, b"{}").expect("write");
            if old {
                let when = std::time::SystemTime::now()
                    - std::time::Duration::from_millis(RETIRED_KEEP_MS + 1_000);
                std::fs::File::open(&path)
                    .and_then(|f| f.set_modified(when))
                    .expect("aged");
            }
            path
        };
        let (orphan, young) = (folder("orphan", true), folder("young", false));
        let live = folder("live", true);
        std::fs::write(store.dir("leases").join("live.json"), b"{}").expect("lease");
        let foreign = store.dir("launch").join("orphan+2.other");
        std::fs::create_dir(&foreign).expect("dir");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).expect("dir");
        std::fs::write(outside.join("precious"), b"x").expect("write");
        let linked = store.dir("launch").join("orphan+3.members");
        std::os::unix::fs::symlink(&outside, &linked).expect("link");
        store.prune();
        assert!(!orphan.exists(), "no lease names it and it is old");
        assert!(young.exists() && live.exists() && foreign.exists());
        assert!(outside.join("precious").exists(), "never through a link");
    }

    #[test]
    fn the_prune_removes_old_files_only_and_never_through_a_link() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let root = store.root().to_path_buf();
        let (old, young) = (
            root.join("retired/old.json"),
            root.join("retired/young.json"),
        );
        old_file(&old);
        std::fs::write(&young, b"{}").expect("write");
        let (live, leftover) = (root.join("tickets/run.json"), root.join("tickets/.new-run"));
        old_file(&live);
        std::fs::write(&leftover, b"{}").expect("write");
        age(&leftover, LEFTOVER_KEEP_MS + 1_000);
        let project = store.dir("peaks").join("p");
        std::fs::create_dir_all(&project).expect("dir");
        let (record, unfinished) = (project.join("t.suite.json"), project.join(".new-1-2"));
        old_file(&record);
        std::fs::write(&unfinished, b"{}").expect("write");
        age(&unfinished, LEFTOVER_KEEP_MS + 1_000);
        store.prune();
        assert!(!old.exists() && young.exists());
        assert!(live.exists() && !leftover.exists());
        assert!(
            record.exists() && !unfinished.exists(),
            "an unfinished write is swept"
        );

        // A project's folder replaced by a link to a folder elsewhere, which no pin guards.
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).expect("dir");
        let kept = outside.join(".new-1-2");
        std::fs::write(&kept, b"{}").expect("write");
        age(&kept, LEFTOVER_KEEP_MS + 1_000);
        std::os::unix::fs::symlink(&outside, store.dir("peaks").join("linked")).expect("link");
        store.prune();
        assert!(kept.exists(), "a linked project folder is refused");

        // `retired/` replaced by a link to a folder elsewhere.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("dir");
        let precious = elsewhere.join("precious.json");
        old_file(&precious);
        std::fs::remove_dir_all(root.join("retired")).expect("rm");
        std::os::unix::fs::symlink(&elsewhere, root.join("retired")).expect("link");
        store.prune();
        assert!(precious.exists(), "a linked folder is refused");
    }

    /// Fills `folder` with files called `names`, all last written `ago` ms ago.
    fn fill(folder: &Path, ago: u64, names: impl IntoIterator<Item = String>) {
        let one = folder.with_extension("one");
        std::fs::write(&one, b"{}").expect("write");
        age(&one, ago);
        for name in names {
            std::fs::hard_link(&one, folder.join(name)).expect("a file");
        }
    }

    fn count(folder: &Path) -> usize {
        std::fs::read_dir(folder).expect("read").count()
    }

    /// All of these runs ended within the week.
    #[test]
    fn retired_leases_past_the_most_go_oldest_first_with_the_next_grants() {
        const HOUR_MS: u64 = 3_600_000;
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let folder = store.dir("retired");
        let now = now_ms();
        let run = |n: usize| format!("{}-{n}.json", now - 2 * HOUR_MS - n as u64);
        let past = 2 * REMOVALS_PER_FOLDER;
        fill(&folder, 2 * HOUR_MS, (0..RETIRED_MOST + past).map(run));
        // It was made first and ended just now, so somebody may still ask for it.
        let long = folder.join(format!("{:x}-1-0.json", now - 48 * HOUR_MS));
        std::fs::write(&long, b"{}").expect("write");

        store.cleanup();
        assert_eq!(
            count(&folder),
            RETIRED_MOST + 1 + past - REMOVALS_PER_FOLDER
        );
        store.cleanup();
        store.cleanup();
        assert_eq!(count(&folder), RETIRED_MOST + 1);
        assert!(long.exists() && folder.join(run(RETIRED_MOST - 1)).exists());

        fill(&folder, 2 * HOUR_MS, ["chosen.json".to_owned()]);
        store.cleanup();
        assert_eq!(
            count(&folder),
            RETIRED_MOST + 2,
            "the next sweep is in an hour"
        );
    }

    #[test]
    fn a_sweep_that_left_old_files_goes_on_with_the_next_grant() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let folder = store.dir("launch");
        let acks = (0..=2 * REMOVALS_PER_FOLDER).map(|n| format!("gone+{n}.ack"));
        fill(&folder, RETIRED_KEEP_MS + 1_000, acks);
        for left in [REMOVALS_PER_FOLDER + 1, 1, 0] {
            store.cleanup();
            assert_eq!(count(&folder), left);
        }
    }

    #[test]
    fn a_prune_never_follows_a_changed_ancestor() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        // The queue's own folder moves away, and a link to a folder of the same shape takes its
        // place.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::rename(store.root(), dir.path().join("moved")).expect("move");
        std::fs::create_dir_all(elsewhere.join("retired")).expect("dirs");
        let precious = elsewhere.join("retired/precious.json");
        old_file(&precious);
        std::os::unix::fs::symlink(&elsewhere, store.root()).expect("link");
        store.prune();
        assert!(precious.exists());
        // A real folder in its place is not the one the queue opened either.
        std::fs::remove_file(store.root()).expect("unlink");
        std::fs::rename(&elsewhere, store.root()).expect("swap in");
        store.prune();
        assert!(store.root().join("retired/precious.json").exists());
    }

    /// A run's launcher may leave in its witness folder the proof a later reader needs to see its
    /// unit gone, so the folder stays until the lease is set aside, and goes with it. So does what
    /// a killed starter handed its command, because nobody reads it any more. The acknowledgement
    /// stays, as evidence.
    #[test]
    fn a_lease_set_aside_takes_its_witness_folder_and_its_handed_files_with_it() {
        const GIB: u64 = 1 << 30;
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let mut queue =
            crate::Queue::new(store.clone(), fastgate_schedule::Limits::test_defaults());
        queue.limits.disk_floor = fastgate_base::amount::Amount::Count(0).into();
        queue.scopes = false;
        queue.probe = crate::Probe::Fixed(fastgate_schedule::model::Machine::fixed(
            16,
            128 * GIB,
            128 * GIB,
        ));
        let run = fastgate_base::RunId::new("done").expect("ID");
        let ticket = crate::ticket::fixture(run.clone(), dir.path(), "fixture", "test", 1, GIB);
        let lease = queue
            .admit(ticket, fastgate_schedule::Wait::No, &mut |_| {})
            .expect("granted");
        let registration = lease.record().ticket.registration();
        let admission = store.admission().expect("admission");
        let mut launch = store.registered_launch(&registration).expect("record");
        launch.ack = Some("done+fixture.ack".into());
        store
            .write_launch(&admission, &run, &launch)
            .expect("launch");
        let witness =
            crate::machine::witness::witness_dir(&store.dir("launch").join("done+fixture.ack"));
        std::fs::create_dir_all(&witness).expect("witness");
        std::fs::write(witness.join("members.json"), b"emptied").expect("proof");
        let file = |name: &str| store.dir("launch").join(name);
        for name in ["done+x.plan", "done+fixture.ack", "done2+x.plan"] {
            std::fs::write(file(name), b"handed over").expect("a file");
        }
        drop(admission);
        lease.release().expect("released");

        let admission = store.admission().expect("admission");
        store
            .reclaim(&admission, &[store.lease_path(&run)])
            .expect("set aside");

        assert!(store.dir("retired").join("done.json").exists());
        let record = |folder: &str| store.dir(folder).join("done.run");
        assert!(!record("leases").exists() && !record("retired").exists());
        assert!(!witness.exists(), "the witness goes with its lease");
        assert!(!file("done+x.plan").exists(), "so does a handed file");
        assert!(file("done+fixture.ack").exists() && file("done2+x.plan").exists());
    }

    #[test]
    fn a_runs_acknowledgement_and_log_stay_while_its_lease_does() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let root = store.root().to_path_buf();
        old_file(&root.join("leases/live.json"));
        let (ack, log) = (
            root.join("launch/live+1-2.ack"),
            store.dir("output").join("live+1-2-0.log"),
        );
        // What a killed starter had handed its command goes the same way.
        let (plan, done_plan) = (
            root.join("launch/live+x.plan"),
            root.join("launch/done+x.plan"),
        );
        let (done_ack, done_log) = (
            root.join("launch/done+1-2.ack"),
            store.dir("output").join("done+1-2-0.log"),
        );
        for f in [&ack, &log, &plan, &done_ack, &done_log, &done_plan] {
            old_file(f);
        }
        store.prune();
        assert!(
            ack.exists() && log.exists() && plan.exists(),
            "a live run's evidence stays, however old"
        );
        assert!(!done_ack.exists() && !done_log.exists() && !done_plan.exists());
    }

    #[test]
    fn missing_leases_keep_aged_acknowledgements_and_logs() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let (ack, log) = (
            store.root().join("launch/live+1-2.ack"),
            store.dir("output").join("live+1-2-0.log"),
        );
        old_file(&ack);
        old_file(&log);
        std::fs::rename(store.dir("leases"), dir.path().join("moved")).expect("lost leases");
        store.prune();
        assert!(ack.exists() && log.exists());
    }

    #[test]
    fn the_cleaner_reads_submission_after_the_starters_flock_is_gone() {
        if !crate::scope::available() {
            return;
        }
        let root = tempfile::tempdir().expect("private store");
        let store = Store::at(&root.path().join("queue")).expect("store");
        let run = RunId::new("monitor-phase").expect("run");
        let slice = Slice::for_run(&run);
        let registration = Registration {
            run,
            seq: 1,
            ledger_root: None,
        };
        let ack = "monitor-phase+1.ack";
        let path = store.monitor_claim_path(ack);
        store
            .write_monitor(&registration, ack, &slice, SliceOwnership::claim(ack))
            .expect("claim");
        let discovered = read_monitor(&path).expect("read").expect("claim");
        store
            .write_monitor(&registration, ack, &slice, SliceOwnership::submitting(ack))
            .expect("promote");

        let owner = slice.create(ack, 256 << 20, 100).expect("accepted launch");
        slice.unstarted_ownership(&owner).expect("realized slice");
        let settled = store.cleanup_monitor(&path, &discovered.registration);
        let left = slice.dir().exists();
        let _ = slice.stop_owned(&owner, false);
        settled.expect("the accepted launch is retired");
        assert!(!left, "the first phase read would have kept the slice");
        assert!(!path.exists());
    }

    #[test]
    fn failed_slice_lookup_keeps_pending_cleanup() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let parent = dir.path().join("parent");
        std::fs::write(&parent, "no longer a directory").expect("failed lookup");
        let slice = "app-fastgate_x.slice".to_owned();
        store
            .pend(&Pending {
                dir: parent.join(&slice),
                boot_id: crate::store::boot_id().expect("boot ID").to_owned(),
                slice: slice.clone(),
                ownership: Default::default(),
            })
            .expect("pending");
        let record = store.dir("cleanup").join(format!("{slice}.json"));
        store.cleanup();
        assert!(record.exists(), "a failed lookup cannot prove absence");
    }

    #[test]
    fn one_cleaner_at_a_time_and_a_record_that_cannot_be_read_stays() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let held = store.cleaner().expect("the stamp");
        assert!(store.cleaner().is_none(), "another process cleans now");
        let _inherited = held.file().try_clone().expect("duplicate the cleaner lock");
        drop(held);
        assert!(
            store.cleaner().is_some(),
            "the inherited descriptor holds no lock"
        );
        let record = store.dir("cleanup").join("app-fastgate_x.slice.json");
        std::fs::write(&record, b"{\"slice\":").expect("half a record");
        store.cleanup();
        assert!(record.exists(), "kept for the next sweep");
    }
}
