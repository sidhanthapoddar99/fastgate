//! The queue's files. There is one queue per user, whatever home a run uses, so its live state is
//! in the user's runtime folder, `$XDG_RUNTIME_DIR/fastgate/queue/`, which no home setting moves:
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
//! What a run leaves for later stays in `queue/` in the home, because it is history, and the
//! runtime folder is small and emptied at logout:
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

mod cpu;
mod entries;
mod files;
mod launch;
mod marks;
mod open;

pub(crate) use open::read_small;
mod reclaim;
mod turns;

pub use entries::{Damaged, Liveness, STALL_MS, Scan, liveness};
pub use files::{LeaseFile, TicketFile};
pub use launch::{LaunchRecord, Presence, Stage, populated};
pub use marks::{Holds, Mark};

use crate::model::{RunId, now_ms};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_home::{Area, Home};
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The admission lock inside `queue/`, outside every format's folder.
const LOCK: &str = "admit.lock";

/// The folder of format 1 inside `queue/`.
pub const GENERATION: &str = "v1";

/// The folders of live state, in the runtime folder.
const LIVE: [&str; 7] = [
    "tickets", "leases", "launch", "retired", "cleanup", "holds", "cancel",
];

/// The folders of what runs leave for later, in the home.
const KEPT: [&str; 2] = ["peaks", "output"];

/// The machine queue: its live state in one place for the user, and what its runs leave in a home.
#[derive(Debug, Clone)]
pub struct Store {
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

impl Store {
    /// The user's queue, keeping what its runs leave in `home`, its folders created.
    pub fn open(home: &Home) -> fast_gate_diag::Result<Self> {
        Self::split(&runtime_queue()?, &home.path(Area::Queue))
    }

    /// The user's queue for a command that only reads, or `None` when it has none yet; `kept` is
    /// the home's `queue/` folder, which may not exist. Nothing is created; a folder that is there
    /// must be a real folder of this user.
    pub fn existing(kept: &Path) -> fast_gate_diag::Result<Option<Self>> {
        let queue = runtime_queue()?;
        let root = queue.join(GENERATION);
        for dir in [&queue, &root] {
            match std::fs::symlink_metadata(dir) {
                Ok(_) => check_dir(dir)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(io(dir, "read", &e)),
            }
        }
        local(&queue)?;
        layout(&root)?;
        Ok(Some(Self {
            lock: queue.join(LOCK),
            pinned: pin(&root)?,
            kept_pin: None,
            root,
            kept: kept.join(GENERATION),
        }))
    }

    /// Attach a launcher to existing live state. An old launcher may never recreate a queue
    /// that disappeared before it could attach.
    pub(crate) fn for_launcher(root: &Path) -> fast_gate_diag::Result<Self> {
        let queue = root
            .parent()
            .filter(|_| root.file_name().is_some_and(|n| n == GENERATION))
            .ok_or_else(|| io(root, "opened", &std::io::ErrorKind::InvalidInput.into()))?;
        check_dir(queue)?;
        check_dir(root)?;
        local(queue)?;
        layout(root)?;
        Ok(Self {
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
            lock: live.join(LOCK),
            pinned: pin(&root)?,
            kept_pin: Some(identity(&kept)?),
            root,
            kept,
        })
    }

    /// Checks that the live folders are the ones the queue opened.
    pub(crate) fn check_pinned(&self) -> fast_gate_diag::Result<()> {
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
            Liveness::Alive => return Ok(Some(RunState::Running)),
            Liveness::Unknown(why) => return Err(unknown(run, &why)),
            Liveness::Dead | Liveness::Gone => {}
        }
        match liveness(&self.ticket_path(run)) {
            Liveness::Alive => Ok(Some(RunState::Waiting)),
            Liveness::Unknown(why) => Err(unknown(run, &why)),
            Liveness::Dead | Liveness::Gone => Ok(None),
        }
    }

    /// Takes the machine-wide admission lock, waiting for it. Every change to tickets, leases and
    /// marks happens under it. Two locks make it: the lock file, which every writer of this format
    /// takes, and then the format's own folder, which the queue pinned when it opened, so a lock
    /// file removed or replaced while one process holds it never lets a second process in, and a
    /// folder replaced since is an error. Both are opened without following a link or blocking.
    pub fn admission(&self) -> fast_gate_diag::Result<Admission> {
        self.admission_until(Instant::now() + Duration::from_secs(10))
    }

    fn admission_until(&self, end: Instant) -> fast_gate_diag::Result<Admission> {
        let file = self.lock_file(end)?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let dir = rustix::fs::open(&self.root, flags, rustix::fs::Mode::empty())
            .map_err(|e| io(&self.root, "opened", &e.into()))?;
        let stat = rustix::fs::fstat(&dir).map_err(|e| io(&self.root, "read", &e.into()))?;
        if Some((stat.st_dev, stat.st_ino)) != self.pinned("") {
            let why = "it was moved or replaced since this fast-gate opened the queue";
            return Err(io(&self.root, "locked", &std::io::Error::other(why)));
        }
        lock_until(&dir, &self.root, end)?;
        Ok(Admission {
            _file: file,
            _dir: dir,
        })
    }

    /// The lock file, locked: the file that has the lock's name once it is held, so a waiter that
    /// locked a file since replaced takes the new one.
    fn lock_file(&self, end: Instant) -> fast_gate_diag::Result<File> {
        let path = &self.lock;
        loop {
            let file = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC).bits() as i32)
                .open(path)
                .map_err(|e| io(path, "opened", &e))?;
            let held = file.metadata().map_err(|e| io(path, "read", &e))?;
            if !held.is_file() {
                return Err(io(path, "opened", &std::io::ErrorKind::InvalidInput.into()));
            }
            lock_until(&file, path, end)?;
            // Gone or replaced since it was opened: take the file that has the name now. Any
            // other failure to look is an error, never a reason to try again forever.
            let named = match std::fs::symlink_metadata(path) {
                Ok(m) => Some(m),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(io(path, "read", &e)),
            };
            if named.is_some_and(|m| m.dev() == held.dev() && m.ino() == held.ino()) {
                return Ok(file);
            }
        }
    }
}

fn lock_until(fd: impl rustix::fd::AsFd, path: &Path, end: Instant) -> fast_gate_diag::Result<()> {
    use rustix::fs::FlockOperation::NonBlockingLockExclusive;
    use rustix::io::Errno;
    while Instant::now() < end {
        match rustix::fs::flock(&fd, NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(Errno::WOULDBLOCK | Errno::INTR) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(io(path, "locked", &e.into())),
        }
    }
    let e = std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "admission lock deadline elapsed",
    );
    Err(io(path, "locked", &e))
}

use rustix::fs::OFlags;
use std::os::unix::fs::OpenOptionsExt;

/// Creates `dir` if it is missing, and checks it is a real folder this user owns.
pub(crate) fn make_dir(dir: &Path) -> fast_gate_diag::Result<()> {
    match std::fs::create_dir(dir) {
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
    let tmp = live.join(format!(
        ".{GENERATION}-new-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let built = std::iter::once(tmp.clone())
        .chain(LIVE.iter().map(|d| tmp.join(d)))
        .try_for_each(|d| make_dir(&d));
    let placed = built.and_then(|()| {
        let flags = rustix::fs::RenameFlags::NOREPLACE;
        match rustix::fs::renameat_with(rustix::fs::CWD, &tmp, rustix::fs::CWD, &root, flags) {
            Ok(()) => Ok(()),
            // Another process made it first.
            Err(rustix::io::Errno::EXIST | rustix::io::Errno::NOTEMPTY) => Ok(()),
            Err(e) => Err(io(&root, "created", &e.into())),
        }
    });
    for d in LIVE
        .iter()
        .map(|d| tmp.join(d))
        .chain(std::iter::once(tmp.clone()))
    {
        let _ = std::fs::remove_dir(d);
    }
    placed?;
    layout(&root)
}

/// Checks that the format's folder at `root` holds every live folder.
fn layout(root: &Path) -> fast_gate_diag::Result<()> {
    check_dir(root)?;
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
    let meta = std::fs::symlink_metadata(dir).map_err(|e| io(dir, "read", &e))?;
    Ok((meta.dev(), meta.ino()))
}

/// Whether `run` is still in the queue cannot be told.
fn unknown(run: &RunId, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("whether run {run} still runs cannot be told: {why}"),
    ))
}

/// Set to `1`, the queue lives under `XDG_RUNTIME_DIR` as given, apart from the user's one queue,
/// on purpose: for a test that must not touch the machine's real queue.
pub const PRIVATE_QUEUE_ENV: &str = "FASTGATE_PRIVATE_QUEUE";

/// `$XDG_RUNTIME_DIR/fastgate/queue`, the user's one queue, with `fastgate/` made. The runtime
/// folder itself must be there and be this user's own, as the login session makes it, and be the
/// user's one runtime folder, so no two processes of one user ever plan in two queues.
fn runtime_queue() -> fast_gate_diag::Result<PathBuf> {
    let set = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let Some(runtime) = set.filter(|d| d.is_absolute()) else {
        return Err(Box::new(Diagnostic::error(
            &code::NO_RUNTIME_DIR,
            "XDG_RUNTIME_DIR is not set to an absolute path".to_owned(),
        )));
    };
    match std::fs::symlink_metadata(&runtime) {
        Ok(_) => {
            check_dir(&runtime).map_err(|_| no_runtime(&runtime, "is not this user's folder"))?
        }
        Err(e) => return Err(no_runtime(&runtime, &e.to_string())),
    }
    if std::env::var_os(PRIVATE_QUEUE_ENV).is_none_or(|v| v != "1") {
        let uid = rustix::process::getuid().as_raw();
        the_users_one(&runtime, &PathBuf::from(format!("/run/user/{uid}")))?;
    }
    let ours = runtime.join("fastgate");
    make_dir(&ours)?;
    Ok(ours.join("queue"))
}

/// Checks that `runtime` is the user's one runtime folder: `logind`, the folder the login manager
/// makes for the user. Without a verified common folder the queue cannot be shared safely.
fn the_users_one(runtime: &Path, logind: &Path) -> fast_gate_diag::Result<()> {
    check_dir(logind).map_err(|d| no_runtime(logind, &d.cause))?;
    let same = |p: &Path| std::fs::canonicalize(p).map_err(|e| no_runtime(p, &e.to_string()));
    if same(runtime)? == same(logind)? {
        return Ok(());
    }
    Err(no_runtime(
        runtime,
        &format!(
            "is not this user's runtime folder {}, so a queue there would be apart from the \
             user's one queue; set {PRIVATE_QUEUE_ENV}=1 for a queue apart on purpose",
            logind.display()
        ),
    ))
}

fn no_runtime(dir: &Path, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_RUNTIME_DIR,
        format!("XDG_RUNTIME_DIR {}: {why}", dir.display()),
    ))
}

/// Filesystems whose locks do not hold the way the queue needs, by `statfs` type: NFS, SMB, CIFS,
/// SMB2, AFS, Ceph, Coda and NCP.
const NETWORK: [i64; 8] = [
    0x6969,
    0x517b,
    0xff53_4d42,
    0xfe53_4d42,
    0x5346_414f,
    0x00c3_6400,
    0x7375_7245,
    0x564c,
];

/// Refuses a queue on a network filesystem.
fn local(dir: &Path) -> fast_gate_diag::Result<()> {
    let fs = rustix::fs::statfs(dir).map_err(|e| io(dir, "read", &e.into()))?;
    if is_network(fs.f_type as i64) {
        return Err(Box::new(Diagnostic::error(
            &code::NETWORK_FS,
            format!("{} is on a network filesystem", dir.display()),
        )));
    }
    Ok(())
}

fn is_network(f_type: i64) -> bool {
    NETWORK.contains(&(f_type & 0xffff_ffff))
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

/// Proof that the admission lock is held. Dropping it releases the lock.
#[derive(Debug)]
pub struct Admission {
    _file: File,
    _dir: rustix::fd::OwnedFd,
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
    fn a_network_filesystem_is_told_from_a_local_one() {
        assert!(is_network(0x6969), "NFS");
        assert!(is_network(0xff53_4d42), "CIFS");
        assert!(!is_network(0xef53), "ext4");
        assert!(!is_network(0x0102_1994), "tmpfs");
        let dir = tempfile::tempdir().expect("temp");
        local(dir.path()).expect("a local folder");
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

    #[test]
    fn a_replaced_admission_lock_never_lets_a_second_process_in() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let first = store.admission().expect("lock");
        std::fs::remove_file(&store.lock).expect("remove");
        let (tx, rx) = std::sync::mpsc::channel();
        let other = store.clone();
        let waiter = std::thread::spawn(move || {
            let second = other.admission().expect("a new lock file is taken");
            tx.send(()).expect("sent");
            drop(second);
        });
        let early = rx.recv_timeout(std::time::Duration::from_millis(300));
        assert!(early.is_err(), "the second admission waits for the first");
        drop(first);
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("then it is let in");
        waiter.join().expect("the waiter");
    }

    #[test]
    fn a_stalled_admission_holder_returns_an_error_at_the_deadline() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let _first = store.admission().expect("lock");
        let d = store
            .admission_until(Instant::now() + Duration::from_millis(15))
            .expect_err("stalled holder");
        assert!(d.cause.contains("deadline"), "{d:?}");
    }

    #[test]
    fn a_fifo_in_the_admission_locks_place_is_refused_at_once() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let made = std::process::Command::new("mkfifo")
            .arg(&store.lock)
            .status();
        assert!(made.expect("mkfifo runs").success());
        assert!(store.admission().is_err(), "refused, not waited on");
    }

    #[test]
    fn only_the_users_one_runtime_folder_holds_the_queue() {
        let dir = tempfile::tempdir().expect("temp");
        let (logind, other) = (dir.path().join("logind"), dir.path().join("other"));
        std::fs::create_dir(&logind).expect("folder");
        std::fs::create_dir(&other).expect("folder");
        assert!(the_users_one(&logind, &logind).is_ok());
        let d = the_users_one(&other, &logind).expect_err("a second runtime folder");
        assert_eq!(d.code.id, code::NO_RUNTIME_DIR.id);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&logind, &link).expect("link");
        assert!(
            the_users_one(&link, &logind).is_ok(),
            "the same folder by another name"
        );
        let none = dir.path().join("no-logind");
        for runtime in [&logind, &other] {
            let d = the_users_one(runtime, &none).expect_err("no common runtime folder");
            assert_eq!(d.code.id, code::NO_RUNTIME_DIR.id);
        }
    }
}
