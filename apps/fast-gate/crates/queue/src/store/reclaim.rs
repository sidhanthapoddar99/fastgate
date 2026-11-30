//! Setting aside what dead runs left. Under the admission lock only files move: a dead lease goes to
//! `retired/`, its slice is written to `cleanup/` before that, and dead tickets go. Stopping slices
//! and pruning old files call `systemctl` and list folders, so they run after the lock is released,
//! where a stalled user manager or a week of retired runs delays nobody's admission. A cleanup that
//! fails stays in `cleanup/` and is tried again.

use super::entries::{is_json, remove};
use super::{Admission, Store, io};
use crate::model::{RunId, now_ms};
use crate::scope::Slice;
use rustix::fs::{AtFlags, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// How often old files are pruned.
const PRUNE_EVERY_MS: u64 = 3_600_000;
/// How long a retired lease is kept, for `tree`.
const RETIRED_KEEP_MS: u64 = 7 * 24 * 3_600_000;
/// How long a hidden file a writer left behind is kept: far longer than any write takes.
const LEFTOVER_KEEP_MS: u64 = 3_600_000;

/// A slice to stop, `cleanup/<slice>.json`.
#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    slice: String,
    dir: PathBuf,
    boot_id: String,
    #[serde(default)]
    ownership: crate::scope::SliceOwnership,
}

/// Pre-submission claims use a sidecar that a format-1 cleaner leaves alone. The
/// ordinary launch record remains readable and can be reclaimed by either version.
#[derive(Debug, Serialize, Deserialize)]
struct MonitorClaim {
    registration: crate::model::Registration,
    pending: Pending,
}

impl Store {
    /// Sets the dead entries aside. Only under the admission lock, so no entry being written is
    /// mistaken for a dead one.
    pub fn reclaim(&self, a: &Admission, dead: &[PathBuf]) -> fast_gate_diag::Result<()> {
        let leases = self.dir("leases");
        for path in dead {
            let lease = path.parent() == Some(leases.as_path()) && is_json(path);
            let Some(name) = path.file_name().filter(|_| lease) else {
                remove(path)?;
                continue;
            };
            self.pend_launch(a, path)?;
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

    /// Give the cleaner verified empty slices while retaining their active lease files.
    pub(crate) fn schedule_retirement(
        &self,
        _: &Admission,
        paths: &[PathBuf],
    ) -> fast_gate_diag::Result<()> {
        for path in paths {
            if let Some(lease) = self.read_lease(path)? {
                let record = self.registered_launch(&lease.ticket.registration())?;
                self.pend_record(record)?;
            }
        }
        Ok(())
    }

    fn pend_launch(&self, a: &Admission, path: &Path) -> fast_gate_diag::Result<()> {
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
        self.recover_dead_job_lease(a, path, &run)?;
        self.pend_record(record)
    }

    fn pend_record(&self, record: super::LaunchRecord) -> fast_gate_diag::Result<()> {
        if record.on_this_boot()?
            && let (Some(slice), Some(dir)) = (record.slice, record.slice_dir)
        {
            self.pend(&Pending {
                slice,
                dir,
                boot_id: super::boot_id()?.to_owned(),
                ownership: record.slice_ownership,
            })?;
        }
        Ok(())
    }

    pub(crate) fn claim_monitor(
        &self,
        _: &Admission,
        registration: &crate::model::Registration,
        ack: &str,
        slice: &Slice,
        ownership: crate::scope::SliceOwnership,
    ) -> fast_gate_diag::Result<()> {
        let (path, bytes) = self.monitor_update(registration, ack, slice, ownership)?;
        Self::write_cleanup_bytes(&path, &bytes)
    }

    pub(crate) fn monitor_update(
        &self,
        registration: &crate::model::Registration,
        ack: &str,
        slice: &Slice,
        ownership: crate::scope::SliceOwnership,
    ) -> fast_gate_diag::Result<(PathBuf, Vec<u8>)> {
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
        let bytes = serde_json::to_vec(&claim).map_err(|e| io(&path, "written", &e.into()))?;
        Ok((path, bytes))
    }

    pub(crate) fn confirm_monitor(&self, _: &Admission, ack: &str) -> fast_gate_diag::Result<()> {
        remove(&self.monitor_claim_path(ack))
    }

    fn monitor_claim_path(&self, ack: &str) -> PathBuf {
        self.dir("cleanup").join(format!("{ack}.monitor"))
    }

    fn pend(&self, p: &Pending) -> fast_gate_diag::Result<()> {
        self.write_cleanup(&self.dir("cleanup").join(format!("{}.json", p.slice)), p)
    }

    /// Publish the cleanup record by rename so a reader sees it whole.
    fn write_cleanup(&self, path: &Path, record: &impl Serialize) -> fast_gate_diag::Result<()> {
        let bytes = serde_json::to_vec(record).map_err(|e| io(path, "written", &e.into()))?;
        Self::write_cleanup_bytes(path, &bytes)
    }

    fn write_cleanup_bytes(path: &Path, bytes: &[u8]) -> fast_gate_diag::Result<()> {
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

    /// Stops the slices dead runs left, without waiting for systemd, and prunes old files once an
    /// hour. Never under the admission lock. One process cleans at a time, holding the lock of the
    /// `pruned` stamp; another that finds it held does nothing, because the holder is at it. Each
    /// sweep does a bounded amount of work, and what it leaves waits for the next.
    pub fn cleanup(&self) {
        let Some(stamp) = self.cleaner() else {
            return;
        };
        let Some(mut state) = CleanState::read(&stamp) else {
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
        state.write(&stamp);
        drop(stamp);
        if let Some(ledger) = self.jobs() {
            ledger.recover_closed();
        }
    }

    fn cleanup_one(&self, path: &Path) {
        let Ok(Some(bytes)) = super::open::read_small(path) else {
            return;
        };
        if is_monitor(path) {
            if let Ok(claim) = serde_json::from_slice::<MonitorClaim>(&bytes) {
                self.cleanup_monitor(path, &claim);
            }
        } else if let Ok(pending) = serde_json::from_slice::<Pending>(&bytes) {
            self.retire_pending(path, &pending);
        }
    }

    fn cleanup_monitor(&self, path: &Path, claim: &MonitorClaim) {
        let lease_path = self.lease_path(&claim.registration.run);
        match self.read_lease(&lease_path) {
            Ok(None) => {}
            Ok(Some(lease)) if lease.ticket.registration() != claim.registration => {}
            Ok(Some(_)) => {
                // The launcher cannot attach without the starter's lock. A pending, unbound
                // monitor does not prove tree liveness and cannot hold its own cleanup back.
                if !matches!(
                    super::liveness(&lease_path),
                    super::Liveness::Dead | super::Liveness::Gone
                ) {
                    return;
                }
                match self.launch_record(&claim.registration.run) {
                    Ok(Some(record))
                        if record.registered == Some(claim.registration.seq)
                            && matches!(
                                record.slice_ownership,
                                crate::scope::SliceOwnership::Owned { .. }
                            ) =>
                    {
                        // Attachment published the verified tree but did not unlink the claim.
                        let _ = std::fs::remove_file(path);
                        return;
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
            Err(_) => return,
        }
        self.retire_pending(path, &claim.pending);
    }

    fn retire_pending(&self, path: &Path, pending: &Pending) {
        let Ok(boot) = super::boot_id() else {
            return;
        };
        if pending.boot_id != boot {
            let _ = std::fs::remove_file(path);
            return;
        }
        if let Some(slice) = Slice::from_dir(&pending.dir).filter(|s| s.name == pending.slice)
            && slice.stop_owned(&pending.ownership, true)
        {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Try the verified retention cleanup once before a disk-blocked run queues.
    pub(crate) fn prune_for_space(&self) {
        if let Some(_stamp) = self.cleaner() {
            self.prune();
        }
    }

    /// The `pruned` stamp, locked by this process, or `None` when another process cleans now or
    /// the stamp cannot be opened.
    fn cleaner(&self) -> Option<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(self.root.join("pruned"))
            .ok()?;
        let regular = file.metadata().is_ok_and(|m| m.is_file());
        (regular && file.try_lock().is_ok()).then_some(file)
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
            ("holds", true),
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
        let bytes = crate::bounded_io::bytes(stamp, 512, crate::bounded_io::READ_TIMEOUT).ok()?;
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
        held.unlock().expect("release the cleaner lock");
        let record = store.dir("cleanup").join("app-fastgate_x.slice.json");
        std::fs::write(&record, b"{\"slice\":").expect("half a record");
        store.cleanup();
        assert!(record.exists(), "kept for the next sweep");
    }
}
