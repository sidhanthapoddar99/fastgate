//! The queue's files. There is one queue per user, whatever home a run uses, so its live state is
//! under the account's password-database home, in `.fastgate-queue/`:
//!
//! ```text
//! admit.lock             one admission at a time, for every format
//! v1/tickets/<run>.json  a waiting run, locked by the process that waits, touched at each check
//! v1/leases/<run>.json   a running run, locked by its starter and its command
//! v1/leases/<run>.run    how far the run's command has got, and where it runs
//! v1/launch/<run>.ack    what the run's launcher did: started, failed to start, or cancelled
//! v1/retired/<run>.json  a lease whose run has ended, kept a week for `tree`
//! v1/cleanup/<slice>.json  a slice a dead run left, to stop
//! v1/holds/<name>.json   `run-<run>` or `project-<id>`: a hold `fast-gate queue hold` placed
//! v1/cancel/<run>.json   a run `fast-gate queue cancel` named
//! v1/cpu.json            the CPU sampler's recent readings
//! v1/turns.json          when each project last got a grant, for taking turns
//! ```
//!
//! Per-home history stays in `queue/` in the selected fast-gate home:
//!
//! ```text
//! v1/peaks/<project>/<target>.<class>.json  the measured peaks of recent runs, and its `.lock`
//! v1/output/<run>.log    a `--json` run's command output, kept a week
//! ```
//!
//! Format 1 lives in `v1/`. A record only ever gains fields, and an enum value a reader does not
//! know reads as the most cautious one it does. Anything else is a new format in a new folder beside
//! `v1/`: its writer also writes `v1/` while any supported version reads only that, and every
//! version takes the one `admit.lock`. The plan's order is part of the format, because two versions
//! that order differently could each keep room for the other's runs.
//! Job activation leaves a boot-neutral fence in `v1/` before opening `v2/`. Legacy planners
//! refuse grants at that fence because they cannot account for retained job outputs.

mod activation;
mod cpu;
mod entries;
mod files;
mod identity;
mod invocation;
pub(crate) mod staged;
#[cfg(test)]
pub(crate) use invocation::checkout_test;
mod job_grant;
mod job_record;
mod job_ticket;
mod launch;
mod marks;
mod memory;
mod open;
mod output;
pub(crate) mod reservation;

pub(crate) use open::read_small;
mod reclaim;
mod turns;

pub use activation::JobLedger;
pub use entries::{Damaged, Liveness, STALL_MS, Scan, liveness};
pub use files::{LeaseFile, TicketFile};
pub(crate) use identity::HeldAdmission;
pub use identity::boot_id;
pub use identity::{Admission, PRIVATE_QUEUE_ENV};
use identity::{private_runtime, queue_path};
pub(crate) use launch::owned_presence;
pub(crate) use launch::populated_owned;
pub use launch::{LaunchRecord, Presence, Stage, populated};
pub use marks::{Holds, Mark};
pub use output::OutputWriter;
pub(crate) use output::{DiskReserves, InputCheck, OutputDebit, OutputRead, OutputWatch};

use crate::model::{RunId, now_ms};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_home::{Area, Home};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

/// The admission lock inside `queue/`, outside every format's folder.
const LOCK: &str = "admit.lock";

/// The folder of format 1 inside `queue/`.
pub const GENERATION: &str = "v1";

/// The folders of live state, in the account home queue.
const LIVE: [&str; 7] = [
    "tickets", "leases", "launch", "retired", "cleanup", "holds", "cancel",
];

/// The folders of what runs leave for later, in the home.
const KEPT: [&str; 2] = ["peaks", "output"];

/// The machine queue: its live state in one place for the user, and what its runs leave in a home.
#[derive(Debug, Clone)]
pub struct Store {
    kind: StoreKind,
    root: PathBuf,
    lock: PathBuf,
    kept: PathBuf,
    /// The device and inode of the format's folder and of every live folder in it, in the order of
    /// [`LIVE`], when the queue was opened. A scan checks them again, so a folder moved or replaced
    /// since is an error, never an empty queue, and a prune works only in the folders pinned.
    pinned: Vec<(u64, u64)>,
    /// The same for the kept folder, when the queue made it; `None` for a queue opened to read.
    kept_pin: Option<(u64, u64)>,
}

#[derive(Debug, Clone)]
enum StoreKind {
    Legacy,
    Jobs(Box<JobLedger>),
}

impl Store {
    /// The user's queue, keeping what its runs leave in `home`, its folders created.
    pub fn open(home: &Home) -> fast_gate_diag::Result<Self> {
        let live = queue_path()?;
        if private_runtime().is_some()
            && let Some(parent) = live.parent()
        {
            make_dir(parent)?;
        }
        Self::split(&live, &home.path(Area::Queue))?.routed()
    }

    // The private fixture store may be different from the real enclosing run's ledger.
    pub(crate) fn account_for_child(&self) -> fast_gate_diag::Result<Option<Self>> {
        if private_runtime().is_none() {
            return Ok(None);
        }
        let root = identity::account_queue()?.join(GENERATION);
        match root.symlink_metadata() {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io(&root, "read", &error)),
        }
        let mut account = Self::for_launcher(&root)?;
        account.kept.clone_from(&self.kept);
        account.kept_pin = self.kept_pin;
        account.routed().map(Some)
    }

    /// The user's queue for a command that only reads, or `None` when it has none yet; `kept` is
    /// the home's `queue/` folder, which may not exist. Nothing is created; a folder that is there
    /// must be a real folder of this user.
    pub fn existing(kept: &Path) -> fast_gate_diag::Result<Option<Self>> {
        let queue = queue_path()?;
        let root = queue.join(GENERATION);
        for dir in [&queue, &root] {
            match std::fs::symlink_metadata(dir) {
                Ok(_) => check_dir(dir)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(None);
                }
                Err(e) => return Err(io(dir, "read", &e)),
            }
        }
        local(&queue)?;
        layout(&root)?;
        Self {
            kind: StoreKind::Legacy,
            lock: queue.join(LOCK),
            pinned: pin(&root)?,
            kept_pin: None,
            root,
            kept: kept.join(GENERATION),
        }
        .routed()
        .map(Some)
    }

    /// Attach a launcher to existing live state. An old launcher may never recreate a queue
    /// that disappeared before it could attach.
    pub(crate) fn for_launcher(root: &Path) -> fast_gate_diag::Result<Self> {
        if root
            .file_name()
            .is_some_and(|name| name == activation::LEDGER || name == activation::OUTPUT_LEDGER)
        {
            let parent = root
                .parent()
                .ok_or_else(|| io(root, "opened", &std::io::ErrorKind::InvalidInput.into()))?;
            let legacy = Self::for_launcher(&parent.join(GENERATION))?;
            let ledger = JobLedger::open_active(&legacy)?.ok_or_else(|| {
                io(
                    root,
                    "opened",
                    &std::io::Error::other("the job queue is not active"),
                )
            })?;
            if ledger.root() != root {
                return Err(io(
                    root,
                    "opened",
                    &std::io::Error::other("the launch belongs to an inactive job ledger"),
                ));
            }
            let mut store = ledger.store()?;
            store.kept = root.to_path_buf();
            return Ok(store);
        }
        let queue = root
            .parent()
            .filter(|_| root.file_name().is_some_and(|n| n == GENERATION))
            .ok_or_else(|| io(root, "opened", &std::io::ErrorKind::InvalidInput.into()))?;
        check_dir(queue)?;
        check_dir(root)?;
        local(queue)?;
        layout(root)?;
        Ok(Self {
            kind: StoreKind::Legacy,
            lock: queue.join(LOCK),
            pinned: pin(root)?,
            root: root.to_path_buf(),
            kept: root.to_path_buf(),
            kept_pin: None,
        })
    }

    /// The queue with everything in the folder `queue`, its folders created: for tests.
    pub fn at(queue: &Path) -> fast_gate_diag::Result<Self> {
        Self::split(queue, queue)
    }

    /// The queue with its live state in `live` and what runs leave in `kept`, its folders created.
    /// Every folder must be a real folder of this user, never a link, so no write or removal in
    /// the queue can land elsewhere.
    pub fn split(live: &Path, kept: &Path) -> fast_gate_diag::Result<Self> {
        let root = live.join(GENERATION);
        make_dir(live)?;
        local(live)?;
        make_format(live)?;
        let kept = kept.join(GENERATION);
        for dir in [kept.parent().unwrap_or(&kept).to_path_buf(), kept.clone()]
            .into_iter()
            .chain(KEPT.iter().map(|d| kept.join(d)))
        {
            make_dir(&dir)?;
        }
        Ok(Self {
            kind: StoreKind::Legacy,
            lock: live.join(LOCK),
            pinned: pin(&root)?,
            kept_pin: Some(identity(&kept)?),
            root,
            kept,
        })
    }

    fn routed(self) -> fast_gate_diag::Result<Self> {
        match JobLedger::open_active(&self)? {
            Some(ledger) => ledger.store(),
            None => Ok(self),
        }
    }

    /// Checks that the live folders are the ones the queue opened.
    pub(crate) fn check_pinned(&self) -> fast_gate_diag::Result<()> {
        if let StoreKind::Jobs(ledger) = &self.kind {
            return ledger.verify_active();
        }
        if pin(&self.root)? == self.pinned {
            return Ok(());
        }
        let why = "it was moved or replaced since this fast-gate opened the queue";
        Err(io(&self.root, "used", &std::io::Error::other(why)))
    }

    /// The pinned identity of the live folder `name`, or of the format's folder for `""`.
    pub(crate) fn pinned(&self, name: &str) -> Option<(u64, u64)> {
        if name.is_empty() {
            return self.pinned.first().copied();
        }
        let at = LIVE.iter().position(|d| *d == name)?;
        self.pinned.get(at + 1).copied()
    }

    /// The pinned identity of the kept folder, when the queue made it.
    pub(crate) fn kept_pinned(&self) -> Option<(u64, u64)> {
        self.kept_pin
    }

    /// The kept folder.
    pub(crate) fn kept(&self) -> &Path {
        &self.kept
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The address of machine-wide state that does not change with the job protocol.
    pub(crate) fn shared_root(&self) -> &Path {
        match &self.kind {
            StoreKind::Legacy => self.root(),
            StoreKind::Jobs(ledger) => ledger.shared_root(),
        }
    }

    pub(crate) fn dir(&self, name: &str) -> PathBuf {
        if KEPT.contains(&name) {
            self.kept.join(name)
        } else {
            self.root.join(name)
        }
    }

    /// Where `run`'s lease is, whether or not it exists.
    pub fn lease_path(&self, run: &RunId) -> PathBuf {
        self.dir("leases").join(format!("{run}.json"))
    }

    /// A new file for the output of one command started under `--json` in `run`. A run may start
    /// more than one, and a run inside it has its ID, so the name also holds this process's ID, the
    /// time and a count of the names this process made.
    pub fn output_path(&self, run: &RunId) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // `+` is in no run ID, so the run's name is what comes before it.
        let name = format!("{run}+{:x}-{:x}-{n:x}.log", std::process::id(), now_ms());
        self.dir("output").join(name)
    }

    /// Where `run`'s ticket is, whether or not it exists.
    pub fn ticket_path(&self, run: &RunId) -> PathBuf {
        self.dir("tickets").join(format!("{run}.json"))
    }

    /// Whether `run` waits, runs, or is not in the queue.
    /// One whose lease or ticket cannot be told alive or dead is FG8003, exit 3.
    pub fn state(&self, run: &RunId) -> fast_gate_diag::Result<Option<RunState>> {
        match self.lease_liveness(&self.lease_path(run)) {
            Liveness::Alive | Liveness::Retiring => return Ok(Some(RunState::Running)),
            Liveness::Unknown(why) => return Err(unknown(run, &why)),
            Liveness::Dead | Liveness::Gone => {}
        }
        match liveness(&self.ticket_path(run)) {
            Liveness::Alive => Ok(Some(RunState::Waiting)),
            Liveness::Unknown(why) => Err(unknown(run, &why)),
            Liveness::Dead | Liveness::Gone | Liveness::Retiring => Ok(None),
        }
    }
}

/// Creates `dir` if it is missing, and checks it is a real folder this user owns.
pub(crate) fn make_dir(dir: &Path) -> fast_gate_diag::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io(dir, "created", &e)),
    }
    check_dir(dir)
}

/// Makes the format's folder under `live` with every live folder in it, at once: it is built under
/// a hidden name and renamed into place, so no reader ever sees a format folder with a live folder
/// missing. One that is there must hold every live folder; a missing one is an error, never made
/// again, because the live entries it held may still be held where it went.
fn make_format(live: &Path) -> fast_gate_diag::Result<()> {
    let root = live.join(GENERATION);
    match std::fs::symlink_metadata(&root) {
        Ok(_) => return layout(&root),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(&root, "read", &e)),
    }
    let tmp = tempfile::Builder::new()
        .prefix(".v1-new-")
        .tempdir_in(live)
        .map_err(|e| io(live, "created", &e))?;
    for dir in LIVE {
        make_dir(&tmp.path().join(dir))?;
    }
    match rustix::fs::renameat_with(
        rustix::fs::CWD,
        tmp.path(),
        rustix::fs::CWD,
        &root,
        rustix::fs::RenameFlags::NOREPLACE,
    ) {
        Ok(()) | Err(rustix::io::Errno::EXIST | rustix::io::Errno::NOTEMPTY) => {}
        Err(e) => return Err(io(&root, "created", &e.into())),
    }
    layout(&root)
}

/// Checks that the format's folder at `root` holds every live folder.
fn layout(root: &Path) -> fast_gate_diag::Result<()> {
    check_dir(root)?;
    local(root)?;
    for dir in LIVE.iter().map(|d| root.join(d)) {
        match std::fs::symlink_metadata(&dir) {
            Ok(_) => check_dir(&dir)?,
            Err(e) => return Err(io(&dir, "found", &e)),
        }
    }
    Ok(())
}

/// The device and inode of the format's folder and of every live folder in it. Every live folder
/// must be on the format folder's device, so a lease always moves to `retired/` by a rename.
fn pin(root: &Path) -> fast_gate_diag::Result<Vec<(u64, u64)>> {
    let mut out = vec![identity(root)?];
    for name in LIVE {
        let dir = root.join(name);
        let id = identity(&dir)?;
        if id.0 != out[0].0 {
            let why = "it is on another filesystem than the queue's folder";
            return Err(io(&dir, "used", &std::io::Error::other(why)));
        }
        out.push(id);
    }
    Ok(out)
}

/// The device and inode of `dir`, never through a link.
pub(crate) fn identity(dir: &Path) -> fast_gate_diag::Result<(u64, u64)> {
    identity_now(dir).map_err(|e| io(dir, "read", &e))
}

fn identity_now(dir: &Path) -> std::io::Result<(u64, u64)> {
    let meta = dir.symlink_metadata()?;
    Ok((meta.dev(), meta.ino()))
}

/// Whether `run` is still in the queue cannot be told.
fn unknown(run: &RunId, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("whether run {run} still runs cannot be told: {why}"),
    ))
}

/// The filesystem types allowed to hold the machine queue.
const LOCAL_FS: [&[u8]; 6] = [b"ext4", b"xfs", b"btrfs", b"tmpfs", b"f2fs", b"bcachefs"];

/// Prove the filesystem is local before any operation that relies on boot IDs or file locks.
fn local(dir: &Path) -> fast_gate_diag::Result<()> {
    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

    let mount = statx(CWD, dir, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID)
        .map_err(|e| filesystem_refused(dir, &format!("its mount ID could not be read: {e}")))?;
    if mount.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(filesystem_refused(dir, "its mount ID is unavailable"));
    }
    // A network filesystem can report the backing store's magic. Use the kernel's
    // mount type for this directory's own mount ID.
    let table = File::open("/proc/self/mountinfo").map_err(|e| {
        filesystem_refused(dir, &format!("the mount table could not be opened: {e}"))
    })?;
    require_local_mount(dir, mount.stx_mnt_id, BufReader::new(table))
}

fn require_local_mount(
    dir: &Path,
    mount: u64,
    mut table: impl BufRead,
) -> fast_gate_diag::Result<()> {
    let id = mount.to_string();
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = table.read_until(b'\n', &mut line).map_err(|e| {
            filesystem_refused(dir, &format!("the mount table could not be read: {e}"))
        })?;
        if size == 0 {
            return Err(filesystem_refused(
                dir,
                "its mount ID is missing from the mount table",
            ));
        }
        if let Some(rest) = line.strip_prefix(id.as_bytes())
            && rest.starts_with(b" ")
        {
            let kind = mount_kind(rest)
                .ok_or_else(|| filesystem_refused(dir, "its mount entry has no filesystem type"))?;
            if kind == b"zfs" {
                return Err(filesystem_refused(
                    dir,
                    "filesystem type zfs is not supported for the queue store",
                ));
            }
            if !LOCAL_FS.contains(&kind) {
                return Err(filesystem_refused(
                    dir,
                    &format!(
                        "filesystem type {} is not proven local",
                        String::from_utf8_lossy(kind)
                    ),
                ));
            }
            return Ok(());
        }
    }
}

fn mount_kind(entry: &[u8]) -> Option<&[u8]> {
    let separator = entry.windows(3).position(|field| field == b" - ")?;
    let mut fields = entry[separator + 3..].splitn(2, |&byte| byte == b' ');
    let kind = fields.next()?;
    (!kind.is_empty() && fields.next().is_some()).then_some(kind)
}

fn filesystem_refused(dir: &Path, cause: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NETWORK_FS,
        format!("{}: {cause}", dir.display()),
    ))
}

/// Whether `dir` is a real folder of this user, never a link.
fn check_dir(dir: &Path) -> fast_gate_diag::Result<()> {
    let meta = std::fs::symlink_metadata(dir).map_err(|e| io(dir, "read", &e))?;
    let own = meta.uid() == rustix::process::geteuid().as_raw();
    if meta.file_type().is_symlink() || !meta.is_dir() || !own {
        let why = "it must be a folder of this user, not a link";
        return Err(io(dir, "used", &std::io::Error::other(why)));
    }
    Ok(())
}

/// Where a run is in the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    Waiting,
    Running,
}

pub(crate) fn io(path: &Path, verb: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::QUEUE_IO,
        format!("{} could not be {verb}: {e}", path.display()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_queue_refuses_a_9p_mount_by_its_own_mount_id() {
        let table = b"10 1 0:5 / /backing rw - xfs /dev/part1 rw\n\
                      11 1 0:6 / /queue rw - 9p export rw\n";
        let error = require_local_mount(Path::new("/queue"), 11, &table[..])
            .expect_err("the queue mount ID points to 9p");
        assert_eq!(error.code.id, "FG8022");
        assert!(error.cause.contains("9p"), "{error}");
        require_local_mount(Path::new("/backing"), 10, &table[..]).expect("XFS mount");
    }

    #[test]
    fn the_queue_refuses_zfs_at_the_mount_check() {
        let table = b"10 1 0:5 / / rw - ext4 /dev/part1 rw\n\
                      11 10 0:6 / /queue rw - zfs pool/queue rw\n";
        let error = require_local_mount(Path::new("/queue"), 11, &table[..])
            .expect_err("a ZFS dataset cannot hold the queue");
        assert_eq!(error.code.id, "FG8022");
        assert_eq!(error.exit_code(), 3);
        assert!(
            error.cause.contains("filesystem type zfs is not supported"),
            "{error}"
        );
    }

    #[test]
    fn only_the_listed_mount_types_can_hold_the_queue() {
        for kind in ["ext4", "xfs", "btrfs", "tmpfs", "f2fs", "bcachefs"] {
            let table = format!("12 1 0:6 / /path\\040here rw shared:2 - {kind} /dev/part2 rw\n");
            require_local_mount(Path::new("/path here"), 12, table.as_bytes())
                .expect("listed kind");
        }
        for kind in ["ext2", "ext3", "nfs", "cifs", "overlay", "unknown"] {
            let table = format!("12 1 0:6 / /tmp rw - {kind} none rw\n");
            let error = require_local_mount(Path::new("/tmp"), 12, table.as_bytes())
                .expect_err("unlisted kind");
            assert_eq!(error.code.id, "FG8022", "{kind}");
        }
        let error =
            require_local_mount(Path::new("/tmp"), 1, &b""[..]).expect_err("no mount entry");
        assert_eq!(error.code.id, "FG8022");
    }

    #[test]
    fn a_large_mount_table_still_proves_a_local_filesystem() {
        use std::io::{Cursor, Write};

        let mut table = Vec::new();
        for id in 100..25_000 {
            writeln!(
                table,
                "{id} 1 0:6 / /other/path/{id} rw - overlay overlay rw"
            )
            .unwrap();
        }
        assert!(table.len() > 1024 * 1024);
        table.extend_from_slice(b"12 1 0:6 / /queue rw - ext4 /dev/part1 rw\n");
        require_local_mount(Path::new("/queue"), 12, Cursor::new(table)).expect("ext4 mount");
    }

    #[test]
    fn the_queue_accepts_the_tmpfs_mount_for_shared_memory() {
        local(Path::new("/dev/shm")).expect("shared memory is a tmpfs mount");
    }

    #[test]
    fn the_queue_refuses_a_real_mount_of_an_unlisted_kind() {
        let error = local(Path::new("/proc")).expect_err("procfs cannot hold the ledger");
        assert_eq!(error.code.id, "FG8022");
        assert!(
            error
                .cause
                .contains("filesystem type proc is not proven local"),
            "{error}"
        );
    }

    #[test]
    fn a_linked_queue_folder_is_refused() {
        let dir = tempfile::tempdir().expect("temp");
        let queue = dir.path().join("queue");
        Store::at(&queue).expect("a real queue opens");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("dir");
        let retired = queue.join(GENERATION).join("retired");
        std::fs::remove_dir(&retired).expect("rmdir");
        std::os::unix::fs::symlink(&elsewhere, &retired).expect("link");
        assert!(Store::at(&queue).is_err(), "a linked retired/ is refused");
    }
}
