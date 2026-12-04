//! Sidecar owner locks keep every queue record readable on Windows.
//!
//! A lost owner unlocks an unused admission. A record that may already have started a tree
//! continues to charge the queue until the owner records positive retirement evidence.

use crate::model::{self, Registration, RunId, Ticket};
use crate::{schedule::Live, tree::TreeState};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_store::{Area, Home, atomic, file, flock::FileLock, regular};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const PRIVATE_QUEUE_ENV: &str = "FASTGATE_PRIVATE_QUEUE";
const GENERATION: &str = "portable-v1";
const ROOT_DIRS: [&str; 6] = ["tickets", "leases", "retired", "owners", "holds", "cancel"];
pub(crate) const MAX_BYTES: usize = 1 << 20;

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    kept: PathBuf,
    pinned: Vec<file::FileId>,
}

pub struct Admission {
    _file: FileLock,
    #[cfg(unix)]
    _directory: FileLock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    Running,
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Worker {
    pub(crate) pid: u32,
    pub(crate) birth: u64,
    pub(crate) membership: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Phase {
    Granted,
    Launching,
    Running(Worker),
    Retired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Active {
    pub(crate) lease: model::Lease,
    pub(crate) phase: Phase,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Holds {
    pub runs: BTreeSet<RunId>,
    pub projects: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    Run(RunId),
    Project(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Damaged {
    pub run: String,
    pub lease: bool,
    pub why: String,
}

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) leases: Vec<Live>,
    pub(crate) tickets: Vec<Ticket>,
    pub(crate) damaged: Vec<Damaged>,
    pub(crate) holds: Holds,
}

impl Store {
    pub fn open(home: &Home) -> Result<Self> {
        Self::split(&queue_path()?, &home.path(Area::Queue))
    }

    pub fn existing(kept: &Path) -> Result<Option<Self>> {
        let root = queue_path()?.join(GENERATION);
        match root.symlink_metadata() {
            Ok(_) => Self::pin(root, kept.join("v1")).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io(&root, "read", &error)),
        }
    }

    pub fn at(queue: &Path) -> Result<Self> {
        Self::split(queue, queue)
    }

    pub fn split(live: &Path, kept: &Path) -> Result<Self> {
        make_dir(live)?;
        let root = live.join(GENERATION);
        let kept = kept.join("v1");
        for path in ROOT_DIRS
            .map(|name| root.join(name))
            .into_iter()
            .chain([kept.join("output"), kept.join("peaks")])
        {
            make_dir(&path)?;
        }
        Self::pin(root, kept)
    }

    fn pin(root: PathBuf, kept: PathBuf) -> Result<Self> {
        let pinned = first_and_dirs(&root)
            .map(|path| {
                directory(&path)
                    .and_then(|file| file::id_from_file(&file))
                    .map_err(|error| io(&path, "pinned", &error))
            })
            .collect::<Result<_>>()?;
        Ok(Self { root, kept, pinned })
    }

    fn check_pinned(&self) -> Result<()> {
        for (path, expected) in first_and_dirs(&self.root).zip(&self.pinned) {
            let current = directory(&path)
                .and_then(|file| file::id_from_file(&file))
                .map_err(|error| io(&path, "checked", &error))?;
            if current != *expected {
                return Err(io(
                    &path,
                    "checked",
                    &io::Error::other("the queue directory was replaced"),
                ));
            }
        }
        Ok(())
    }

    pub fn uses_private_fixture() -> bool {
        private_runtime().is_some()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn dir(&self, name: &str) -> PathBuf {
        if matches!(name, "output" | "peaks") {
            self.kept.join(name)
        } else {
            self.root.join(name)
        }
    }

    pub fn ticket_path(&self, run: &RunId) -> PathBuf {
        self.record_path("tickets", run)
    }

    pub fn lease_path(&self, run: &RunId) -> PathBuf {
        self.record_path("leases", run)
    }

    pub fn output_path(&self, run: &RunId) -> PathBuf {
        self.dir("output").join(format!("{run}.log"))
    }

    pub(crate) fn record_path(&self, group: &str, run: &RunId) -> PathBuf {
        // The encoding is stable and preserves IDs whose raw names collide on case-insensitive filesystems.
        self.dir(group).join(format!("{}.json", key(run.as_str())))
    }

    pub fn admission(&self) -> Result<Admission> {
        self.admission_until(Instant::now() + Duration::from_secs(10))
    }

    pub(crate) fn admission_until(&self, deadline: Instant) -> Result<Admission> {
        self.check_pinned()?;
        let path = self.root.join("admission.lock");
        let file = lock_until(open_lock(&path)?, &path, deadline)?;
        let opened =
            file::id_from_file(file.file()).map_err(|error| io(&path, "checked", &error))?;
        let named = file::id_at(&path).map_err(|error| io(&path, "checked", &error))?;
        if opened != named {
            return Err(io(
                &path,
                "locked",
                &io::Error::other("the admission lock was replaced"),
            ));
        }
        #[cfg(unix)]
        let directory = lock_until(
            directory(&self.root).map_err(|error| io(&self.root, "opened", &error))?,
            &self.root,
            deadline,
        )?;
        self.check_pinned()?;
        Ok(Admission {
            _file: file,
            #[cfg(unix)]
            _directory: directory,
        })
    }

    pub(crate) fn owner(&self, run: &RunId) -> Result<FileLock> {
        let path = self.record_path("owners", run);
        let file = open_lock(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(FileLock::from_locked(file)),
            Err(TryLockError::WouldBlock) => Err(Diagnostic::error(
                &code::ALREADY_RUNNING,
                format!("run {run} already owns its queue record"),
            )
            .into()),
            Err(TryLockError::Error(error)) => Err(io(&path, "locked", &error)),
        }
    }

    pub(crate) fn owner_alive(&self, run: &RunId) -> Result<bool> {
        let path = self.record_path("owners", run);
        let file = match lock_options(false).open(&path) {
            Ok(file) => verify_file(file, &path)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(io(&path, "opened", &error)),
        };
        match file.try_lock() {
            Ok(()) => {
                file.unlock()
                    .map_err(|error| io(&path, "unlocked", &error))?;
                Ok(false)
            }
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(error)) => Err(io(&path, "checked", &error)),
        }
    }

    pub(crate) fn next_seq(&self) -> Result<u64> {
        let path = self.root.join("seq.json");
        let seq = read::<u64>(&path)?
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| {
                io(
                    &path,
                    "incremented",
                    &io::Error::other("registration count exhausted"),
                )
            })?;
        write(&path, &seq)?;
        Ok(seq)
    }

    pub(crate) fn active(&self, run: &RunId) -> Result<Option<Active>> {
        let record: Option<Active> = read(&self.lease_path(run))?;
        if record.as_ref().is_some_and(|row| row.lease.run() != run) {
            return Err(io(
                &self.lease_path(run),
                "read",
                &io::Error::other("the record names a different run"),
            ));
        }
        Ok(record)
    }

    pub(crate) fn change(
        &self,
        registration: &Registration,
        from: &Phase,
        phase: Phase,
    ) -> Result<()> {
        let _locked = self.admission()?;
        let run = &registration.run;
        let mut active = self
            .active(run)?
            .filter(|row| row.lease.ticket.registration() == *registration && &row.phase == from)
            .ok_or_else(|| {
                Diagnostic::error(
                    &code::UNREADABLE_ENTRY,
                    format!("run {run}: its launch record changed"),
                )
            })?;
        active.phase = phase;
        write(&self.lease_path(run), &active)
    }

    pub(crate) fn archive(&self, row: &Active) -> Result<()> {
        let run = row.lease.run();
        write(
            &self.record_path("retired", run),
            &row.lease.ticket.registration(),
        )?;
        remove(&self.lease_path(run)).map(|_| ())
    }

    pub fn state(&self, run: &RunId) -> Result<Option<RunState>> {
        if let Some(row) = self.active(run)?
            && occupies(&row.phase, self.owner_alive(run)?)
        {
            return Ok(Some(RunState::Running));
        }
        Ok(
            if self.owner_alive(run)? && read::<Ticket>(&self.ticket_path(run))?.is_some() {
                Some(RunState::Waiting)
            } else {
                None
            },
        )
    }

    pub fn tree(&self, run: &RunId) -> Result<TreeState> {
        let _locked = self.admission()?;
        if let Some(row) = self.active(run)? {
            return Ok(match (row.phase, self.owner_alive(run)?) {
                (Phase::Retired, _) | (Phase::Granted, false) => TreeState::Exited,
                (_, true) => TreeState::Running,
                _ => TreeState::Unknown,
            });
        }
        let archived = read::<Registration>(&self.record_path("retired", run))?;
        Ok(
            if archived.is_some_and(|registration| registration.run == *run) {
                TreeState::Exited
            } else {
                TreeState::Unknown
            },
        )
    }

    pub(crate) fn holds(&self) -> Result<Holds> {
        let mut holds = Holds::default();
        for path in records(&self.dir("holds"))? {
            match read::<Held>(&path)? {
                Some(Held::Run(run)) => {
                    holds.runs.insert(run);
                }
                Some(Held::Project(project)) => {
                    holds.projects.insert(project);
                }
                None => {}
            }
        }
        Ok(holds)
    }

    pub(crate) fn mark(&self, mark: &Mark, value: bool) -> Result<bool> {
        let (prefix, name, recorded) = match mark {
            Mark::Run(id) => ("run", id.as_str(), Held::Run(id.clone())),
            Mark::Project(id) => ("project", id.as_str(), Held::Project(id.clone())),
        };
        let path = self
            .dir("holds")
            .join(format!("{prefix}-{}.json", key(name)));
        if value {
            write(&path, &recorded)?;
            Ok(true)
        } else {
            remove(&path)
        }
    }

    pub(crate) fn mark_cancel(&self, registration: &Registration) -> Result<()> {
        write(&self.record_path("cancel", &registration.run), registration)
    }

    pub(crate) fn cancelled(&self, registration: &Registration) -> Result<bool> {
        Ok(
            read::<Registration>(&self.record_path("cancel", &registration.run))?.as_ref()
                == Some(registration),
        )
    }

    pub fn checkout_roots(&self) -> Result<impl Iterator<Item = PathBuf>> {
        let scan = self.scan(false)?;
        Ok(scan
            .leases
            .into_iter()
            .map(|live| live.lease.ticket.who.worktree)
            .chain(scan.tickets.into_iter().map(|ticket| ticket.who.worktree)))
    }

    pub(crate) fn scan(&self, clean: bool) -> Result<Scan> {
        self.check_pinned()?;
        let mut scan = Scan {
            holds: self.holds()?,
            ..Scan::default()
        };
        for path in records(&self.dir("leases"))? {
            match self.live_at(&path, clean) {
                Ok(Some(live)) => scan.leases.push(live),
                Ok(None) => {}
                Err(error) => scan.damaged.push(Damaged {
                    run: label(&path),
                    lease: true,
                    why: error.cause,
                }),
            }
        }
        for path in records(&self.dir("tickets"))? {
            match self.ticket_at(&path, clean) {
                Ok(Some(ticket)) => scan.tickets.push(ticket),
                Ok(None) => {}
                Err(error) => scan.damaged.push(Damaged {
                    run: label(&path),
                    lease: false,
                    why: error.cause,
                }),
            }
        }
        Ok(scan)
    }

    fn live_at(&self, path: &Path, clean: bool) -> Result<Option<Live>> {
        let Some(row) = read::<Active>(path)? else {
            return Ok(None);
        };
        let run = row.lease.run();
        if self.lease_path(run) != path || !valid_ticket(&row.lease.ticket) {
            return Err(io(path, "read", &io::Error::other("unrecognized lease")));
        }
        let held = self.owner_alive(run)?;
        if !occupies(&row.phase, held) {
            if clean && !held {
                self.archive(&row)?;
            }
            return Ok(None);
        }
        let age_ms = model::now_ms().saturating_sub(row.lease.grant.at_ms);
        Ok(Some(Live {
            lease: row.lease,
            age_ms,
            memory_now: None,
            compiler_threads: 0,
            cpu_usec: None,
            cpu_threads: None,
            slice: None,
        }))
    }

    fn ticket_at(&self, path: &Path, clean: bool) -> Result<Option<Ticket>> {
        let Some(ticket) = read::<Ticket>(path)? else {
            return Ok(None);
        };
        if self.ticket_path(&ticket.run) != path || !valid_ticket(&ticket) {
            return Err(io(path, "read", &io::Error::other("unrecognized ticket")));
        }
        if !self.owner_alive(&ticket.run)? {
            if clean {
                remove(path)?;
            }
            return Ok(None);
        }
        if self.active(&ticket.run)?.is_some() || self.cancelled(&ticket.registration())? {
            return Ok(None);
        }
        Ok(Some(ticket))
    }
}

fn valid_ticket(ticket: &Ticket) -> bool {
    ticket.format == model::FORMAT
        && ticket
            .needs
            .iter()
            .all(|need| model::KNOWN_NEEDS.contains(&need.as_str()))
        && ticket.parent.is_none()
}

fn occupies(phase: &Phase, holder: bool) -> bool {
    match phase {
        Phase::Granted => holder,
        Phase::Launching | Phase::Running(_) => true,
        Phase::Retired => false,
    }
}

fn private_runtime() -> Option<PathBuf> {
    #[cfg(feature = "test-queue")]
    if let Some(runtime) = std::env::var_os(PRIVATE_QUEUE_ENV).map(PathBuf::from) {
        return runtime.is_absolute().then_some(runtime);
    }
    None
}

fn queue_path() -> Result<PathBuf> {
    if let Some(runtime) = private_runtime() {
        directory(&runtime).map_err(|error| io(&runtime, "opened", &error))?;
        return Ok(runtime.join("fastgate").join("queue"));
    }
    if cfg!(feature = "test-queue") {
        return Err(Diagnostic::error(
            &code::QUEUE_LOCATION,
            format!("a test build requires an absolute {PRIVATE_QUEUE_ENV}"),
        )
        .into());
    }
    let home = account_home()
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            Diagnostic::error(
                &code::QUEUE_LOCATION,
                "the current account has no absolute local home",
            )
        })?;
    let home = home
        .canonicalize()
        .map_err(|error| io(&home, "resolved", &error))?;
    Ok(home.join(".fastgate-queue"))
}

#[cfg(target_os = "macos")]
fn account_home() -> Option<PathBuf> {
    nix::unistd::User::from_uid(nix::unistd::Uid::effective())
        .ok()
        .flatten()
        .map(|user| user.dir)
}

#[cfg(windows)]
fn account_home() -> Option<PathBuf> {
    dirs_sys::known_folder_local_app_data()
}

fn first_and_dirs(root: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    root.parent()
        .into_iter()
        .map(Path::to_path_buf)
        .chain(std::iter::once(root.to_path_buf()))
        .chain(ROOT_DIRS.into_iter().map(|name| root.join(name)))
}

fn directory(path: &Path) -> io::Result<File> {
    let dir = regular::open_plain_dir(path)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = dir.metadata()?;
        if metadata.uid() != nix::unistd::Uid::effective().as_raw() || metadata.mode() & 0o022 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "queue directory must be private to the current account",
            ));
        }
    }
    Ok(dir)
}

fn key(id: &str) -> String {
    id.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn label(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn records(dir: &Path) -> Result<Vec<PathBuf>> {
    fs::read_dir(dir)
        .map_err(|error| io(dir, "listed", &error))?
        .filter_map(|entry| match entry {
            Ok(entry) if entry.path().extension().is_some_and(|name| name == "json") => {
                Some(Ok(entry.path()))
            }
            Ok(_) => None,
            Err(error) => Some(Err(io(dir, "listed", &error))),
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
enum Held {
    Run(RunId),
    Project(String),
}

pub(crate) fn io(path: &Path, verb: &str, error: &io::Error) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("{} could not be {verb}: {error}", path.display()),
    )
    .into()
}

pub(crate) fn make_dir(path: &Path) -> Result<()> {
    let _published = atomic::create_dir(path)?;
    directory(path).map_err(|error| io(path, "opened", &error))?;
    Ok(())
}

pub(crate) fn read_small(path: &Path) -> Result<Option<Vec<u8>>> {
    regular::read(path, MAX_BYTES)
        .map_err(|why| io(path, "read", &io::Error::other(format!("{why:?}"))))
}

pub(crate) fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    read_small(path)?
        .map(|bytes| {
            serde_json::from_slice(&bytes).map_err(|error| io(path, "read", &error.into()))
        })
        .transpose()
}

pub(crate) fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(value).map_err(|error| io(path, "written", &error.into()))?;
    if data.len() > MAX_BYTES {
        return Err(io(
            path,
            "written",
            &io::Error::other("queue record exceeds 1 MiB"),
        ));
    }
    match atomic::write(path, &data)? {
        atomic::Written::Durable => Ok(()),
        // Windows does not support flushing every directory handle. A machine failure
        // also ends the trees that could hold this process-local supervisor authority.
        atomic::Written::DurabilityUnknown(error)
            if cfg!(windows)
                && matches!(
                    error.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
                ) =>
        {
            Ok(())
        }
        atomic::Written::DurabilityUnknown(error) => Err(io(path, "flushed", &error)),
    }
}

pub(crate) fn remove(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io(path, "removed", &error)),
    }
}

pub(crate) fn open_lock(path: &Path) -> Result<File> {
    let file = lock_options(true)
        .open(path)
        .map_err(|error| io(path, "opened", &error))?;
    verify_file(file, path)
}

fn verify_file(file: File, path: &Path) -> Result<File> {
    let meta = file.metadata().map_err(|error| io(path, "read", &error))?;
    if !meta.is_file() || file::is_link(&meta) {
        return Err(io(
            path,
            "opened",
            &io::Error::other("a lock must be a plain file"),
        ));
    }
    Ok(file)
}

fn lock_options(create: bool) -> OpenOptions {
    let mut options = File::options();
    options
        .read(true)
        .write(true)
        .create(create)
        .truncate(false);
    #[cfg(target_os = "macos")]
    {
        use nix::fcntl::OFlag;
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const SHARE_READ_WRITE: u32 = 3;
        options
            .custom_flags(OPEN_REPARSE_POINT)
            .share_mode(SHARE_READ_WRITE);
    }
    options
}

fn lock_until(file: File, path: &Path, deadline: Instant) -> Result<FileLock> {
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(FileLock::from_locked(file)),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(4));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io(path, "locked", &io::ErrorKind::TimedOut.into()));
            }
            Err(TryLockError::Error(error)) => return Err(io(path, "locked", &error)),
        }
    }
}

#[derive(Default)]
pub struct CpuWindow {
    _private: (),
}

impl CpuWindow {
    pub fn machine(&mut self) -> Result<f64> {
        crate::machine::busy_threads(Duration::from_millis(250))
    }
}
