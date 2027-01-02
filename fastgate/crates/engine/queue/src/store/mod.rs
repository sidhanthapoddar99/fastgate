//! The queue's files. There is one queue per user, whatever home a run uses, so its live state is
//! under the account's password-database home, in `.fastgate/queue/`. That is fastgate's default
//! home, so with the default home the queue's live state sits beside what its runs leave there
//! (`v1/`), in the same `queue/` folder:
//!
//! ```text
//! admit.lock             one admission at a time
//! v5/tickets/<run>.json  a waiting run, locked by the process that waits, touched at each check
//! v5/leases/<run>.json   a running run, locked by its starter and its command
//! v5/leases/<run>.run    how far the run's command has got, and where it runs
//! v5/launch/<run>.ack    what the run's launcher did: started, failed to start, or cancelled
//! v5/retired/<run>.json  a lease whose run has ended, for `tree`: a week, and the newest 10,000
//! v5/cleanup/<slice>.json  a slice a dead run left, to stop
//! v5/cleanup/<run>.orphan  a run whose launcher died while its tree ran, whose tree is to end
//! v5/cancel/<run>.json   a run `fastgate queue cancel` named
//! v5/.identity          the ID used to bind a registration to its queue
//! v5/cpu.json            the CPU sampler's recent readings
//! ```
//!
//! A queue another generation wrote, such as `v4/`, is never read, changed or removed: a run of
//! this fastgate neither sees its entries nor waits for them.
//!
//! Per-home history stays in `queue/` in the selected fastgate home:
//!
//! ```text
//! v1/peaks/<project>/<target>.<class>.json  the measured peaks of recent runs, and its `.lock`
//! v1/output/<run>.log    a `--json` run's command output, kept a week
//! ```

mod board;
mod cpu;
mod entries;
mod files;
mod identity;
use crate::records;
mod launch;
mod marks;
pub(crate) mod memory;
mod open;
mod projects;
pub(crate) mod reservation;
pub(crate) mod reserve;
pub(crate) mod staged;

pub(crate) use open::{open_lock, read_small};
mod reclaim;
mod services;
pub(crate) use services::meter;
pub use services::{Circles, KeptService, Leftover};

pub use board::Board;
#[cfg(test)]
pub(crate) use cpu::fake as fake_cpu;
pub use cpu::{Busy, Cores, CpuWindow, note_start};
pub(crate) use cpu::{SHORT_WINDOW, wait_for_window};
pub use entries::{Damaged, Liveness, STALL_MS, Scan, liveness};
pub(crate) use fastgate_exec::isolation::handle::Presence;
pub use files::{LeaseFile, TicketFile};
pub use identity::Admission;
pub use identity::boot_id;
#[cfg(feature = "test-queue")]
pub(crate) use identity::private_disk_floor;
pub(crate) use identity::private_runtime;
use identity::queue_path;
pub(crate) use launch::{AttachedTree, LaunchMove, illegal, stop_recorded};
pub use launch::{LaunchPhase, LaunchRecord, Stage};
pub(crate) use reclaim::HANDED;
pub use reclaim::is_handed;
#[cfg(test)]
pub(crate) use reclaim::orphan::SWEEPS;

use crate::machine::prove_local;
use fastgate_base::RunId;
use fastgate_base::fs::file::FileId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_store::{Area, Home};
use std::path::{Path, PathBuf};

/// The admission lock shared by every live queue writer.
const LOCK: &str = "admit.lock";

/// The live queue generation inside the account folder.
pub const GENERATION: &str = "v5";
const KEPT_GENERATION: &str = "v1";
const ID_FILE: &str = ".identity";

/// The folders of live state, in the account home queue.
const LIVE: [&str; 6] = [
    "tickets", "leases", "launch", "retired", "cleanup", "cancel",
];

/// The folders of what runs leave for later, in the home.
const KEPT: [&str; 2] = ["peaks", "output"];

/// A folder of what runs leave for later, in the queue folder of a home at `kept`.
pub(crate) fn kept_folder(kept: &Path, name: &str) -> PathBuf {
    kept.join(KEPT_GENERATION).join(name)
}

type ServiceReadings = std::collections::BTreeMap<PathBuf, crate::history::service::Reading>;

/// The machine queue: its live state in one place for the user, and what its runs leave in a home.
#[derive(Debug, Clone)]
pub struct Store {
    reserve_file: Option<std::sync::Arc<reserve::ReserveFile>>,
    id: String,
    root: PathBuf,
    lock: PathBuf,
    kept: PathBuf,
    /// The device and inode of the format's folder and of every live folder in it, in the order of
    /// [`LIVE`], when the queue was opened. A scan checks them again, so a folder moved or replaced
    /// since is an error, never an empty queue, and a prune works only in the folders pinned.
    pinned: Vec<FileId>,
    /// The same for the kept folder, when the queue made it; `None` for a queue opened to read.
    kept_pin: Option<FileId>,
    /// The account's own queue, which every run of this user shares, and not one a test made in a
    /// folder of its own.
    account: bool,
    /// The home whose runs this process admits, when its path is text.
    home: Option<String>,
    /// Service history revisions already read by this queue and its clones.
    pub(crate) service_readings: std::sync::Arc<std::sync::Mutex<ServiceReadings>>,
}

impl Store {
    /// The user's queue, keeping what its runs leave in `home`, its folders created.
    pub fn open(home: &Home) -> fastgate_diag::Result<Self> {
        let live = queue_path()?;
        if let Some(parent) = live.parent() {
            make_dir(parent)?;
        }
        let mut store = Self::split(&live, &home.path(Area::Queue))?;
        store.account = private_runtime().is_none();
        store.home = home.root().to_str().map(str::to_owned);
        Ok(store)
    }

    pub(crate) fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    /// A test build selected an isolated queue explicitly.
    pub fn uses_private_fixture() -> bool {
        private_runtime().is_some()
    }

    /// The user's queue for a command that only reads, or `None` when it has none yet; `kept` is
    /// the home's `queue/` folder, which may not exist. Nothing is created; a folder that is there
    /// must be a real folder of this user.
    pub fn existing(kept: &Path) -> fastgate_diag::Result<Option<Self>> {
        let queue = queue_path()?;
        let account = private_runtime().is_none();
        Ok(Self::existing_at(&queue, kept)?.map(|store| Self {
            account,
            home: kept.parent().and_then(Path::to_str).map(str::to_owned),
            ..store
        }))
    }

    /// Where this user's live queue is, there or not. Nothing is read in it or created.
    pub fn location() -> fastgate_diag::Result<PathBuf> {
        queue_path()
    }

    fn existing_at(queue: &Path, kept: &Path) -> fastgate_diag::Result<Option<Self>> {
        let root = queue.join(GENERATION);
        for dir in [queue, root.as_path()] {
            match std::fs::symlink_metadata(dir) {
                Ok(_) => check_dir(dir)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(None);
                }
                Err(e) => return Err(io(dir, "read", &e)),
            }
        }
        prove_local(queue)?;
        layout(&root)?;
        let (id, pinned) = identify(&root)?;
        Ok(Some(Self {
            id,
            lock: queue.join(LOCK),
            pinned,
            kept_pin: None,
            root,
            kept: kept.join(KEPT_GENERATION),
            account: false,
            home: None,
            reserve_file: None,
            service_readings: Default::default(),
        }))
    }

    /// Attach a launcher to existing live state. An old launcher may never recreate a queue
    /// that disappeared before it could attach.
    pub(crate) fn for_launcher(root: &Path) -> fastgate_diag::Result<Self> {
        let queue = root
            .parent()
            .filter(|_| root.file_name().is_some_and(|n| n == GENERATION))
            .ok_or_else(|| io(root, "opened", &std::io::ErrorKind::InvalidInput.into()))?;
        check_dir(queue)?;
        check_dir(root)?;
        prove_local(queue)?;
        layout(root)?;
        let (id, pinned) = identify(root)?;
        let account = private_runtime().is_none() && queue_path().is_ok_and(|q| q == queue);
        Ok(Self {
            id,
            lock: queue.join(LOCK),
            pinned,
            root: root.to_path_buf(),
            kept: root.to_path_buf(),
            kept_pin: None,
            account,
            home: None,
            reserve_file: None,
            service_readings: Default::default(),
        })
    }

    /// The queue with everything in the folder `queue`, its folders created: for tests.
    pub fn at(queue: &Path) -> fastgate_diag::Result<Self> {
        Self::split(queue, queue)
    }

    /// The queue with its live state in `live` and what runs leave in `kept`, its folders created.
    /// Every folder must be a real folder of this user, never a link, so no write or removal in
    /// the queue can land elsewhere.
    pub fn split(live: &Path, kept: &Path) -> fastgate_diag::Result<Self> {
        let root = live.join(GENERATION);
        make_dir(live)?;
        prove_local(live)?;
        make_format(live)?;
        let kept = kept.join(KEPT_GENERATION);
        for dir in [kept.parent().unwrap_or(&kept).to_path_buf(), kept.clone()]
            .into_iter()
            .chain(KEPT.iter().map(|d| kept.join(d)))
        {
            make_dir(&dir)?;
        }
        let (id, pinned) = identify(&root)?;
        Ok(Self {
            id,
            lock: live.join(LOCK),
            pinned,
            kept_pin: Some(identity(&kept)?),
            root,
            kept,
            account: false,
            home: None,
            reserve_file: None,
            service_readings: Default::default(),
        })
    }

    /// Checks that the live folders are the ones the queue opened.
    pub(crate) fn check_pinned(&self) -> fastgate_diag::Result<()> {
        if pin(&self.root)? == self.pinned {
            return Ok(());
        }
        let why = "it was moved or replaced since this fastgate opened the queue";
        Err(io(&self.root, "used", &std::io::Error::other(why)))
    }

    /// The pinned identity of the live folder `name`, or of the format's folder for `""`.
    pub(crate) fn pinned(&self, name: &str) -> Option<FileId> {
        if name.is_empty() {
            return self.pinned.first().copied();
        }
        let at = LIVE.iter().position(|d| *d == name)?;
        self.pinned.get(at + 1).copied()
    }

    /// The pinned identity of the kept folder, when the queue made it.
    pub(crate) fn kept_pinned(&self) -> Option<FileId> {
        self.kept_pin
    }

    /// The kept folder.
    pub fn kept(&self) -> &Path {
        &self.kept
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether this is the account's own queue, shared by every run of this user, rather than one
    /// a test made in a folder of its own.
    pub fn is_account_queue(&self) -> bool {
        self.account
    }

    pub(crate) fn root_id(&self) -> &str {
        &self.id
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

    /// Where `run`'s ticket is, whether or not it exists.
    pub fn ticket_path(&self, run: &RunId) -> PathBuf {
        self.dir("tickets").join(format!("{run}.json"))
    }

    /// Whether `run` waits, runs, or is not in the queue.
    /// One whose lease or ticket cannot be told alive or dead is FG8003, exit 3.
    pub fn state(&self, run: &RunId) -> fastgate_diag::Result<Option<RunState>> {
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
pub(crate) fn make_dir(dir: &Path) -> fastgate_diag::Result<()> {
    match fastgate_base::fs::atomic::private_dir_builder().create(dir) {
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
fn make_format(live: &Path) -> fastgate_diag::Result<()> {
    let root = live.join(GENERATION);
    match std::fs::symlink_metadata(&root) {
        Ok(_) => return layout(&root),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(&root, "read", &e)),
    }
    let tmp = tempfile::Builder::new()
        .prefix(".queue-new-")
        .tempdir_in(live)
        .map_err(|e| io(live, "created", &e))?;
    for dir in LIVE {
        make_dir(&tmp.path().join(dir))?;
    }
    let id = Path::new(fastgate_base::random::SOURCE);
    let value = fastgate_base::random::uuid().map_err(|e| io(id, "read", &e))?;
    let file = tmp.path().join(ID_FILE);
    records::durable(
        &file,
        fastgate_base::fs::atomic::write(&file, value.as_bytes())?,
    )?;
    crate::machine::filesystem::rename_format(live, tmp.path(), &root)
        .map_err(|e| io(&root, "created", &e))?;
    fastgate_base::fs::atomic::flush_dir(live).map_err(|e| io(live, "flushed", &e))?;
    layout(&root)
}

fn identify(root: &Path) -> fastgate_diag::Result<(String, Vec<FileId>)> {
    let pinned = pin(root)?;
    let path = root.join(ID_FILE);
    let invalid = std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid queue identity");
    let bytes = read_small(&path)?.ok_or_else(|| io(&path, "read", &invalid))?;
    let id = std::str::from_utf8(&bytes).map_err(|_| io(&path, "read", &invalid))?;
    RunId::new(id)?;
    if pinned.first() != Some(&identity(root)?) {
        let why = std::io::Error::other("the queue changed while reading its identity");
        return Err(io(root, "opened", &why));
    }
    Ok((id.to_owned(), pinned))
}

/// Checks that the format's folder at `root` holds every live folder.
fn layout(root: &Path) -> fastgate_diag::Result<()> {
    check_dir(root)?;
    prove_local(root)?;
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
fn pin(root: &Path) -> fastgate_diag::Result<Vec<FileId>> {
    let mut out = vec![identity(root)?];
    for name in LIVE {
        let dir = root.join(name);
        let id = identity(&dir)?;
        if id.device != out[0].device {
            let why = "it is on another filesystem than the queue's folder";
            return Err(io(&dir, "used", &std::io::Error::other(why)));
        }
        out.push(id);
    }
    Ok(out)
}

/// The device and inode of `dir`, never through a link.
pub(crate) fn identity(dir: &Path) -> fastgate_diag::Result<FileId> {
    fastgate_base::fs::file::id_at(dir).map_err(|e| io(dir, "read", &e))
}

/// Whether `run` is still in the queue cannot be told.
pub(crate) fn unknown(run: &RunId, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("whether run {run} still runs cannot be told: {why}"),
    ))
}

/// Whether `dir` is a real folder of this user, never a link.
fn check_dir(dir: &Path) -> fastgate_diag::Result<()> {
    let meta = std::fs::symlink_metadata(dir).map_err(|e| io(dir, "read", &e))?;
    let own = crate::machine::filesystem::own_folder(&meta);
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

/// The run a file of the queue is named after.
fn run_of(path: &Path) -> Option<RunId> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| RunId::new(s).ok())
}

pub(crate) fn io(path: &Path, verb: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Diagnostic::io(&code::QUEUE_IO, path, verb, e).boxed()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_live_queue_uses_its_own_generation() {
        let dir = tempfile::tempdir().expect("temp");
        let live = dir.path().join("machine");
        let kept = dir.path().join("home-queue");
        let run = RunId::new("other-generation").unwrap();
        let markers: Vec<_> = ["v1", "v2", "v3"]
            .iter()
            .map(|generation| {
                let retired = live.join(generation).join("retired");
                std::fs::create_dir_all(&retired).unwrap();
                let marker = retired.join(format!("{run}.json"));
                std::fs::write(&marker, b"old data").unwrap();
                marker
            })
            .collect();
        assert!(Store::existing_at(&live, &kept).unwrap().is_none());

        let store = Store::split(&live, &kept).unwrap();
        assert_eq!(store.root(), live.join(GENERATION));
        assert_eq!(store.tree(&run).unwrap(), crate::TreeState::Unknown);
        let reopened = Store::existing_at(&live, &kept).unwrap().unwrap();
        assert_eq!(reopened.root_id(), store.root_id());
        for marker in markers {
            assert_eq!(std::fs::read(marker).unwrap(), b"old data");
        }
    }

    #[test]
    fn a_v4_queue_and_its_old_records_are_left_unread() {
        let dir = tempfile::tempdir().expect("temp");
        let live = dir.path().join("machine");
        let kept = dir.path().join("home-queue");
        let old = live.join("v4");
        for folder in LIVE.iter().chain(&["holds"]) {
            std::fs::create_dir_all(old.join(folder)).unwrap();
        }
        let files = [
            (old.join(".identity"), "old-queue".to_owned()),
            (
                old.join("job-old.json"),
                r#"{"id":"old","phase":{"phase":"waiting"}}"#.to_owned(),
            ),
            (
                old.join("invocation-old.json"),
                r#"{"phase":{"phase":"open"},"jobs":["old"]}"#.to_owned(),
            ),
            (
                old.join("output-old.json"),
                r#"{"boot":"b","phase":{"phase":"charged"}}"#.to_owned(),
            ),
            (old.join("leases/old.json"), "{}".to_owned()),
            (
                old.join("leases/old.run"),
                r#"{"format":1,"stage":"running","compiler_cpu":{"charged":{"pid":1,"start":2,"extra":3}}}"#
                    .to_owned(),
            ),
            (old.join("holds/project-p.json"), r#"{"format":4}"#.to_owned()),
        ];
        for (path, text) in &files {
            std::fs::write(path, text).unwrap();
        }
        assert!(Store::existing_at(&live, &kept).unwrap().is_none());

        let store = Store::split(&live, &kept).unwrap();
        assert_eq!(store.root(), live.join("v5"));
        assert!(!store.root().join("holds").exists());
        let scan = store.scan().expect("the old generation is never scanned");
        assert!(scan.leases.is_empty() && scan.tickets.is_empty() && scan.damaged.is_empty());
        let run = RunId::new("old").unwrap();
        assert_eq!(store.state(&run).unwrap(), None);
        assert_eq!(store.launch_record(&run).unwrap(), None);
        store.cleanup();
        for (path, text) in &files {
            assert_eq!(&std::fs::read_to_string(path).unwrap(), text);
        }
    }

    #[test]
    fn a_launch_record_without_a_boot_is_never_taken_for_this_boot() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let run = RunId::new("no-boot").unwrap();
        let slice = dir.path().join("gone.slice");
        let record = serde_json::json!({"format": 1, "stage": "running", "slice_dir": slice});
        std::fs::write(store.launch_path(&run), record.to_string()).unwrap();
        let record = store.launch_record(&run).unwrap().expect("a record");
        let error = record.on_this_boot().expect_err("no boot is no answer");
        assert_eq!(error.code.id, "FG8003");
        assert_eq!(
            error.cause,
            "a launch record names no boot, so where its command runs is unknown"
        );
        assert_eq!(
            record.presence(),
            Presence::Unknown(error.cause.clone()),
            "its empty slice no longer reads as gone"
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
