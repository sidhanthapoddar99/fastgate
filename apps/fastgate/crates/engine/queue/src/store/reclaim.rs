//! Setting aside what dead runs left. Under the admission lock only files move: a dead lease goes to
//! `retired/`, its slice is written to `cleanup/` before that, and dead tickets go. Stopping slices
//! and pruning old files call `systemctl` and list folders, so they run after the lock is released,
//! where a stalled user manager or a week of retired runs delays nobody's admission. A cleanup that
//! fails stays in `cleanup/` and is tried again.

use super::entries::{is_json, remove};
use super::{Admission, LaunchPhase, LaunchRecord, Store, io};
use crate::scope::{Slice, SliceOwnership};
use fastgate_base::RunId;
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::isolation::handle::Handle;
use fastgate_exec::isolation::stop::StopStep;
use fastgate_exec::isolation::systemd::scope::name;
use fastgate_schedule::model::Registration;
use rustix::fs::{AtFlags, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub(crate) mod orphan;
#[cfg(test)]
mod roundtrip;

/// How often old files are pruned.
const PRUNE_EVERY_MS: u64 = 3_600_000;
/// How long a retired lease is kept, for `tree`.
const RETIRED_KEEP_MS: u64 = 7 * 24 * 3_600_000;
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
        for path in dead {
            let lease = path.parent() == Some(leases.as_path()) && is_json(path);
            let Some(name) = path.file_name().filter(|_| lease) else {
                remove(path)?;
                continue;
            };
            self.pend_launch(path)?;
            // Unavailable broker evidence must keep its objects, without stranding queue room.
            let _ = self.retain_retirement(path);
            let to = self.dir("retired").join(name);
            std::fs::rename(path, &to).map_err(|e| io(path, "retired", &e))?;
            let launch = path.with_extension("run");
            if launch.exists() {
                let _ = std::fs::rename(&launch, to.with_extension("run"));
            }
            let _ = std::fs::File::options()
                .write(true)
                .open(&to)
                .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        Ok(())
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
        if self.has_pending_monitor(&registration.run, record)? {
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

    fn pend_launch(&self, path: &Path) -> fastgate_diag::Result<()> {
        let run = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| RunId::new(s).ok())
            .ok_or_else(|| {
                io(
                    path,
                    "retired",
                    &std::io::Error::other("a lease has no valid run ID"),
                )
            })?;
        let record = self
            .launch_record(&run)?
            .ok_or_else(|| super::unknown(&run, "the launch record disappeared before cleanup"))?;
        self.pend_record(record)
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

    pub(super) fn has_pending_monitor(
        &self,
        run: &RunId,
        record: &super::LaunchRecord,
    ) -> fastgate_diag::Result<bool> {
        let (Some(seq), Some(ack)) = (record.registered, record.ack.as_deref()) else {
            return Ok(false);
        };
        if !valid_monitor_ack(run, ack) {
            return Err(super::unknown(
                run,
                "its monitor acknowledgement is invalid",
            ));
        }
        let path = self.monitor_claim_path(ack);
        let Some(claim) = read_monitor(&path)? else {
            return Ok(false);
        };
        if claim.registration.run != *run || claim.registration.seq != seq {
            return Err(super::unknown(
                run,
                "its monitor claim belongs to another registration",
            ));
        }
        Ok(!matches!(
            claim.pending.ownership,
            SliceOwnership::Claimed { .. }
        ))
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

    /// Stops the slices dead runs left and prunes old files once an hour. The bounded sweep is
    /// serialized by the `pruned` stamp outside admission.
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
        if now_ms().saturating_sub(state.pruned) >= PRUNE_EVERY_MS {
            self.prune();
            state.pruned = now_ms();
        }
        state.write(stamp.file());
    }

    fn cleanup_one(&self, path: &Path) {
        if is_monitor(path) {
            if let Ok(Some(claim)) = read_monitor(path) {
                self.cleanup_monitor(path, &claim.registration);
            }
        } else if let Ok(Some(bytes)) = super::open::read_small(path)
            && let Ok(pending) = serde_json::from_slice::<Pending>(&bytes)
        {
            self.retire_pending(path, &pending);
        }
    }

    fn cleanup_monitor(&self, path: &Path, registration: &Registration) {
        let Some(ack) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|ack| valid_monitor_ack(&registration.run, ack))
        else {
            return;
        };
        let Ok(record) = self.unlocked_monitor(registration, ack) else {
            return;
        };
        // Re-read the phase after confirming the starter's flock is gone. The first read
        // may have preceded promotion to Submitting.
        let Ok(Some(claim)) = read_monitor(path) else {
            return;
        };
        if claim.registration != *registration {
            return;
        }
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
                return;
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
        if impossible || self.monitor_retired(path, registration, pending) {
            self.finish_monitor_cleanup(path, registration, ack, None);
        }
    }

    /// Settles a cancelled launch when its starter has left and its exact charge can be retired.
    /// Manager calls run outside the admission lock.
    pub(crate) fn recover_cancelled_start(
        &self,
        registration: &Registration,
    ) -> fastgate_diag::Result<()> {
        let path = self.lease_path(&registration.run);
        let same_lease = || {
            self.read_lease(&path).map(|lease| {
                lease.is_some_and(|lease| lease.ticket.registration() == *registration)
            })
        };
        let record = {
            let _admission = self.admission()?;
            if super::liveness(&path) != super::Liveness::Dead
                || !same_lease()?
                || !self.cancelled(registration)?
            {
                return Ok(());
            }
            self.registered_launch(registration)?
        };
        if record.awaiting_attachment()
            && let Some(ack) = record.ack.as_deref()
            && valid_monitor_ack(&registration.run, ack)
        {
            let monitor = self.monitor_claim_path(ack);
            if let Some(claim) = self.confirmed_create_gone(&monitor, registration, ack) {
                // This observation sends no manager command and leaves the monitor untouched
                // until it can recheck the exact registration under the admission lock.
                self.finish_monitor_cleanup(&monitor, registration, ack, Some(&claim));
            } else if let Some(_cleaner) = self.cleaner() {
                self.cleanup_monitor(&monitor, registration);
            }
        }
        let admission = self.admission()?;
        if !same_lease()? {
            return Ok(());
        }
        match self.lease_liveness(&path) {
            super::Liveness::Dead => self.reclaim(&admission, std::slice::from_ref(&path)),
            super::Liveness::Gone => Ok(()),
            _ => Err(Box::new(Diagnostic::error(
                &code::SIGNAL_FAILED,
                format!(
                    "run {} is marked cancelled before launch and its lease remains charged until retirement is proved",
                    registration.run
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

    fn monitor_retired(&self, path: &Path, registration: &Registration, pending: &Pending) -> bool {
        if matches!(pending.ownership, SliceOwnership::Claimed { .. }) {
            return true;
        }
        let Ok(boot) = super::boot_id() else {
            return false;
        };
        if pending.boot_id != boot {
            return true;
        }
        let Some(slice) = Slice::from_dir(&pending.dir).filter(|slice| slice.name == pending.slice)
        else {
            return false;
        };
        if !matches!(pending.ownership, SliceOwnership::Submitting { .. }) {
            return slice.stop_owned(&pending.ownership, true).is_ok();
        }
        // An uncertain submission with no unit can still arrive. Once bound, save that proof
        // before trying to retire it, so a lost Stop reply can be checked on the next sweep.
        let Ok(owned) = slice.bind_ownership(&pending.ownership) else {
            return false;
        };
        let claim = MonitorClaim {
            registration: registration.clone(),
            pending: Pending {
                ownership: owned,
                ..pending.clone()
            },
        };
        self.write_cleanup(path, &claim).is_ok()
            && slice.stop_owned(&claim.pending.ownership, true).is_ok()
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
                "its starter may still be running",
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

    /// The `pruned` stamp, locked by this process, or `None` when another process cleans now or
    /// the stamp cannot be opened.
    fn cleaner(&self) -> Option<fastgate_base::fs::flock::FileLock> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(self.root.join("pruned"))
            .ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        fastgate_base::fs::flock::FileLock::try_exclusive(file).ok()
    }

    /// Removes retired leases older than a week, the acknowledgements and logs of runs whose lease
    /// is gone, and hidden files writers left behind. Every folder is opened through the folder
    /// above it, never through a link, and must be the folder the queue pinned when it opened, so
    /// nothing outside the queue is ever removed.
    fn prune(&self) {
        let Ok(root) = open_pinned(rustix::fs::CWD, &self.root, self.pinned("")) else {
            return;
        };
        let leases = open_pinned(&root, Path::new("leases"), self.pinned("leases"));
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
                rustix::fs::statat(leases, lease.as_str(), AtFlags::SYMLINK_NOFOLLOW),
                Err(rustix::io::Errno::NOENT)
            )
        };
        for (dir, keep_json) in [
            ("retired", false),
            ("leases", true),
            ("tickets", true),
            ("cancel", true),
            ("cleanup", true),
        ] {
            if let Ok(fd) = open_pinned(&root, Path::new(dir), self.pinned(dir)) {
                let _ = prune_dir(&fd, keep_json, &|_| true);
            }
        }
        if let Ok(fd) = open_pinned(&root, Path::new("launch"), self.pinned("launch")) {
            let _ = prune_dir(&fd, false, &run_gone);
        }
        let Ok(kept) = open_pinned(rustix::fs::CWD, self.kept(), self.kept_pinned()) else {
            return;
        };
        if let Ok(fd) = open_pinned(&kept, Path::new("output"), None) {
            let _ = prune_dir(&fd, false, &run_gone);
        }
        if let Ok(fd) = open_pinned(&kept, Path::new("peaks"), None) {
            let _ = prune_folders(&fd);
        }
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

/// Opens the folder `name` under `at`, never through a link, and checks it is `pin` when one is
/// given: the folder the queue pinned when it opened.
fn open_pinned<Fd: rustix::fd::AsFd>(
    at: Fd,
    name: &Path,
    pin: Option<(u64, u64)>,
) -> rustix::io::Result<rustix::fd::OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(at, name, flags, Mode::empty())?;
    let stat = rustix::fs::fstat(&fd)?;
    match pin {
        Some((dev, ino)) if (stat.st_dev, stat.st_ino) != (dev, ino) => {
            Err(rustix::io::Errno::STALE)
        }
        _ => Ok(fd),
    }
}

/// Prunes the hidden leftovers in each folder inside `dir`, such as one project's peaks, and
/// keeps every record.
fn prune_folders(dir: &rustix::fd::OwnedFd) -> rustix::io::Result<()> {
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        let name = Path::new(std::ffi::OsStr::from_bytes(bytes));
        if let Ok(fd) = open_pinned(dir, name, None) {
            let _ = prune_dir(&fd, true, &|_| true);
        }
    }
    Ok(())
}

/// Removes old files in the folder `fd`, each looked at and removed relative to it, so a link
/// planted anywhere cannot point the prune outside the queue. With `keep_json`, only hidden
/// leftovers go; otherwise a file goes when it is old and `may_go` allows it.
fn prune_dir(
    fd: &rustix::fd::OwnedFd,
    keep_json: bool,
    may_go: &dyn Fn(&[u8]) -> bool,
) -> rustix::io::Result<()> {
    let now = now_ms();
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::read_from(fd)? {
        let entry = entry?;
        let name = entry.file_name().to_owned();
        let bytes = name.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        let hidden = bytes.starts_with(b".");
        let keep_ms = if hidden {
            LEFTOVER_KEEP_MS
        } else if keep_json || !may_go(bytes) {
            continue;
        } else {
            RETIRED_KEEP_MS
        };
        let stat = rustix::fs::statat(fd, &name, AtFlags::SYMLINK_NOFOLLOW)?;
        let regular = rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file();
        let mtime_ms = (stat.st_mtime as u64).saturating_mul(1000);
        if regular && now.saturating_sub(mtime_ms) > keep_ms {
            names.push(name);
        }
        if names.len() >= REMOVALS_PER_FOLDER {
            break;
        }
    }
    for name in names {
        let _ = rustix::fs::unlinkat(fd, &name, AtFlags::empty());
    }
    Ok(())
}

#[cfg(test)]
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
        let (done_ack, done_log) = (
            root.join("launch/done+1-2.ack"),
            store.dir("output").join("done+1-2-0.log"),
        );
        for f in [&ack, &log, &done_ack, &done_log] {
            old_file(f);
        }
        store.prune();
        assert!(
            ack.exists() && log.exists(),
            "a live run's evidence stays, however old"
        );
        assert!(!done_ack.exists() && !done_log.exists());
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

        store.cleanup_monitor(&path, &discovered.registration);
        let state = read_monitor(&path)
            .expect("read")
            .expect("keep the uncertain submission");
        assert_eq!(state.pending.ownership, SliceOwnership::submitting(ack));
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
