//! Temporary files of an owned launch. The lock protects the live writer. The boot and tree in the
//! claim protect its descendants if the launcher dies. Recovery only removes marked directories.

mod claim;
mod read;
mod tree;
mod usage;

use claim::Claim;
pub use read::staging_logs;
use usage::Root;
pub use usage::TempUsage;

use crate::machine::units::systemd::lease::presence::populated;
use crate::machine::{self, procs};
use crate::store::Presence;
use fastgate_base::env::{TEMP_CONTROL_ENV, TMPFS_DIR_ENV};
use fastgate_schedule::model::{FORMAT, Registration, TempLimits};
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const CLAIM: &str = ".fastgate-claim";
const DATA: &str = "data";
const SCRATCH: &str = "scratch";
const LOGS: &str = "logs";
const PREFIX: &str = "run-";
/// Where a run's temporary folders go. Some systems keep `/tmp` on disk, and every Linux has
/// `/dev/shm` in RAM.
const USUAL: [&str; 2] = ["/tmp", "/dev/shm"];
#[cfg(test)]
const MIB: u64 = 1 << 20;

/// Whether a run gets RAM-backed temporary folders of its own here.
pub(crate) const AVAILABLE: bool = true;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Owner {
    Slice(PathBuf),
    Group(u32, u64),
}

impl Owner {
    fn ended(&self) -> bool {
        match self {
            Self::Slice(path) => populated(path) == Ok(false),
            Self::Group(pid, birth) => {
                procs::group_presence(*pid, *birth, None) == Presence::Absent
            }
        }
    }

    fn shmem(&self) -> Option<u64> {
        let Self::Slice(path) = self else { return None };
        crate::machine::cgroup::shmem(path)
    }
}

pub(crate) struct TempRun {
    path: PathBuf,
    root: OwnedFd,
    directory: OwnedFd,
    _lock: fastgate_base::fs::flock::FileLock,
    claim: Claim,
    usage: TempUsage,
    /// Whether some sample was only a lower bound, so the run's peaks are not known.
    incomplete: bool,
}

impl TempRun {
    /// The folder for the run folders of the queue whose identity is `queue`, made when missing.
    /// Every queue of the account has its own, because two queues number their runs separately:
    /// in one shared folder, a sweep by one could remove a folder the other still uses.
    pub(crate) fn root(queue: &str) -> io::Result<PathBuf> {
        let (base, parent) = open_root(true)?;
        let name = queue_folder(queue)?;
        queue_root(&parent, &name)?;
        Ok(base.join(name))
    }

    pub(crate) fn start(
        root: &Path,
        registration: Registration,
        owner: Owner,
        limits: TempLimits,
    ) -> io::Result<Self> {
        let handle = tree::open_dir(root)?;
        check_private(&handle)?;
        if !is_tmpfs(&handle)? {
            return Err(io::Error::other("temporary root is not RAM-backed tmpfs"));
        }
        let (mut claim, reservation) = Claim::reserve(root, registration, owner)?;
        fs::mkdirat(&handle, claim.name(), Mode::RWXU)?;
        let directory = tree::subdir(&handle, claim.name())?;
        check_private(&directory)?;
        let lock = claim.bind(root, &directory)?;
        drop(reservation);
        for name in [DATA, SCRATCH] {
            fs::mkdirat(&directory, name, Mode::RWXU)?;
        }
        if std::env::var_os(TMPFS_DIR_ENV).is_some() {
            fs::mkdirat(&directory, LOGS, Mode::RWXU)?;
        }
        Ok(Self {
            path: root.join(claim.name()),
            root: handle,
            directory,
            _lock: lock,
            claim,
            usage: TempUsage::new(limits.tmpdir, limits.scratch),
            incomplete: false,
        })
    }

    pub(crate) fn env(&self, command: &mut std::process::Command) {
        command
            .env("TMPDIR", self.path.join(DATA))
            .env(TEMP_CONTROL_ENV, &self.path);
    }

    pub(crate) fn sample(&mut self) -> io::Result<Option<String>> {
        let tmpdir = self.sample_tmpdir();
        let scratch = registered_usage(&self.directory, self.usage.scratch_limit_bytes)?;
        self.usage.shmem_peak_bytes = self.usage.shmem_peak_bytes.max(self.claim.owner.shmem());
        self.incomplete |= tmpdir.incomplete || scratch.incomplete;
        let tmp_over = self.usage.record(Root::Tmpdir, tmpdir.bytes);
        let scratch_over = self.usage.record(Root::RunnerScratch, scratch.bytes);
        Ok(tmp_over.or(scratch_over))
    }

    fn sample_tmpdir(&self) -> tree::Sample {
        let mut sample = tree::Sample::default();
        match tree::subdir(&self.directory, OsStr::new(DATA)) {
            Ok(data) => sample.walk(&data, self.usage.tmpdir_limit_bytes),
            Err(rustix::io::Errno::NOENT) => {}
            Err(_) => sample.incomplete = true,
        }
        sample
    }

    /// Removes the folders. The usage is absent when a sample could not measure all of it.
    pub(crate) fn finish(self) -> io::Result<Option<TempUsage>> {
        self.claim.remove(&self.root)?;
        Ok((!self.incomplete).then_some(self.usage))
    }
}

/// The folder for the run folders of the queue whose identity is `queue`, to read in. Nothing is
/// made.
pub(crate) fn existing_root(queue: &str) -> io::Result<PathBuf> {
    let (base, parent) = open_root(false)?;
    let name = queue_folder(queue)?;
    check_private(&tree::subdir(&parent, OsStr::new(&name))?)?;
    Ok(base.join(name))
}

/// The folder that holds every run's temporary folders: the one the user names, or the first of
/// `usual` that lies in RAM.
fn base(named: Option<OsString>, usual: &[&str]) -> PathBuf {
    if let Some(named) = named {
        return named.into();
    }
    let first = usual.iter().find(|folder| in_ram(Path::new(folder)));
    PathBuf::from(first.unwrap_or(&usual[0]))
}

fn in_ram(folder: &Path) -> bool {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let folder = fs::open(folder, flags, Mode::empty());
    folder.is_ok_and(|folder| is_tmpfs(&folder).unwrap_or(false))
}

/// The base the user names. A test build's private queue in RAM keeps it beside itself, so what
/// the test's runs leave there goes with the queue.
fn named_base() -> Option<OsString> {
    let private = || crate::store::private_runtime().filter(|folder| in_ram(Path::new(folder)));
    std::env::var_os(TMPFS_DIR_ENV).or_else(private)
}

fn open_root(create: bool) -> io::Result<(PathBuf, OwnedFd)> {
    let base = base(named_base(), &USUAL);
    let invalid = || {
        io::Error::other(format!(
            "{} must be a private or sticky tmpfs directory. Set {TMPFS_DIR_ENV} to one",
            base.display()
        ))
    };
    if !base.is_absolute() || base.canonicalize()? != base {
        return Err(invalid());
    }
    let parent = fs::openat2(
        fs::CWD,
        &base,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        fs::ResolveFlags::NO_SYMLINKS,
    )?;
    let info = fs::fstat(&parent)?;
    let private = info.st_uid == uid() && info.st_mode & 0o022 == 0;
    if !is_tmpfs(&parent)? || !(private || info.st_mode & 0o1000 != 0) {
        return Err(invalid());
    }
    let name = root_name();
    if create {
        match fs::mkdirat(&parent, name.as_str(), Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let root = tree::subdir(&parent, OsStr::new(&name))?;
    check_private(&root)?;
    Ok((base.join(name), root))
}

const QUEUE_PREFIX: &str = "queue-";

/// The name of a queue's folder under the account's RAM folder: the first group of its identity,
/// which is random. Tests put sockets into the folders below, and a socket's path may only have
/// about a hundred characters, so the whole identity takes too many.
fn queue_folder(queue: &str) -> io::Result<String> {
    fastgate_base::RunId::new(queue)
        .map_err(|_| io::Error::other("the queue's identity is not a plain name"))?;
    let first = queue.split('-').next().unwrap_or(queue);
    Ok(format!("{QUEUE_PREFIX}{first}"))
}

/// The queue's folder `name` in the account's RAM folder `parent`, made when missing, private.
fn queue_root(parent: &OwnedFd, name: &str) -> io::Result<OwnedFd> {
    match fs::mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let root = tree::subdir(parent, OsStr::new(name))?;
    check_private(&root)?;
    Ok(root)
}

/// The folder that holds this account's run folders, there or not. A test build names one only
/// when `FASTGATE_TMPFS_DIR` sets its base, so it never reaches the account's own.
pub fn tmpfs_folder() -> Option<PathBuf> {
    let named = std::env::var_os(TMPFS_DIR_ENV);
    if cfg!(feature = "test-queue") && named.is_none() {
        return None;
    }
    Some(base(named, &USUAL).join(root_name()))
}

fn root_name() -> String {
    format!(".fastgate-{}", uid())
}

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn check_private(fd: &OwnedFd) -> io::Result<()> {
    let meta = fs::fstat(fd)?;
    if meta.st_uid == uid() && meta.st_mode & 0o777 == 0o700 {
        Ok(())
    } else {
        Err(io::Error::other(
            "the temporary directory is not private to this user",
        ))
    }
}

fn is_tmpfs(fd: &OwnedFd) -> io::Result<bool> {
    Ok(fs::fstatfs(fd)?.f_type == 0x0102_1994)
}

/// Sweeps the folder `root` of the queue whose identity is `queue`, and the one that a fastgate up
/// to 0.7.0 named with the whole identity. Called before a new run starts, never while the
/// admission lock is held.
pub(crate) fn sweep_queue(root: &Path, queue: &str) -> io::Result<()> {
    sweep(root)?;
    let earlier = root.with_file_name(format!("{QUEUE_PREFIX}{queue}"));
    match sweep(&earlier) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => {
            eprintln!("fastgate: could not sweep {}: {why}", earlier.display());
        }
        _ => {}
    }
    Ok(())
}

fn sweep(root: &Path) -> io::Result<()> {
    let root = tree::open_dir(root)?;
    check_private(&root)?;
    let boot = crate::store::boot_id().map_err(|d| io::Error::other(d.cause))?;
    for entry in Dir::read_from(&root)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if let Err(why) = claim::sweep_one(&root, name, boot) {
            eprintln!(
                "fastgate: could not sweep claimed temporary folder {}: {why}",
                name.to_string_lossy()
            );
        }
    }
    Ok(())
}

fn open_small(directory: &OwnedFd, name: &OsStr) -> io::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match fs::openat2(
        directory,
        name,
        flags,
        Mode::empty(),
        fs::ResolveFlags::NO_XDEV | fs::ResolveFlags::NO_SYMLINKS,
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let stat = fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_uid != uid() {
        return Ok(None);
    }
    Ok(Some(File::from(fd)))
}

/// The runner registers the actual scratch directory, which may differ across logins and fixtures.
pub(crate) fn register_scratch(registration: &Registration, path: &Path) -> io::Result<()> {
    let (_, directory, _, claim) = read::open_claimed_control()?;
    if &claim.registration != registration {
        return Err(io::Error::other(
            "the temporary directory belongs to a different lease",
        ));
    }
    let anchor = tree::open_dir(path)?;
    if !is_tmpfs(&anchor)? {
        return Err(io::Error::other("runner scratch is not RAM-backed tmpfs"));
    }
    if open_small(&anchor, OsStr::new(CLAIM))?.is_none() {
        return Err(io::Error::other("runner scratch has no claim"));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("invalid runner scratch name"))?;
    let pending = tree::subdir(&directory, OsStr::new(SCRATCH))?;
    let mut file = File::from(fs::openat(
        &pending,
        name,
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    file.write_all(path.as_os_str().as_encoded_bytes())
}

fn registered_usage(parent: &OwnedFd, limit: u64) -> io::Result<tree::Sample> {
    let mut sample = tree::Sample::default();
    if std::env::var_os(TMPFS_DIR_ENV).is_some() {
        match tree::subdir(parent, OsStr::new(LOGS)) {
            Ok(logs) => sample.walk(&logs, limit),
            Err(_) => sample.incomplete = true,
        }
        if sample.bytes > limit {
            return Ok(sample);
        }
    }
    let Ok(scratch) = tree::subdir(parent, OsStr::new(SCRATCH)) else {
        sample.incomplete = true;
        return Ok(sample);
    };
    let Ok(records) = Dir::read_from(&scratch) else {
        sample.incomplete = true;
        return Ok(sample);
    };
    for record in records {
        let Ok(record) = record else {
            sample.incomplete = true;
            break;
        };
        if !matches!(
            record.file_type(),
            FileType::RegularFile | FileType::Unknown
        ) {
            continue;
        }
        let name = OsStr::from_bytes(record.file_name().to_bytes());
        match measure_registered(&mut sample, &scratch, name, limit) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                sample.incomplete = true;
            }
            Err(error) => return Err(error),
        }
        if sample.bytes > limit {
            break;
        }
    }
    Ok(sample)
}

fn measure_registered(
    sample: &mut tree::Sample,
    registry: &OwnedFd,
    name: &OsStr,
    limit: u64,
) -> io::Result<()> {
    let Some(file) = open_small(registry, name)? else {
        return Ok(());
    };
    let bytes =
        fastgate_base::bounded_io::bytes(file, 4096, fastgate_base::bounded_io::READ_TIMEOUT)?;
    let path = Path::new(OsStr::from_bytes(&bytes));
    if !path.is_absolute() || path.file_name() != Some(name) {
        return Ok(());
    }
    let dir = match tree::open_dir(path) {
        Ok(dir) => dir,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(_) => {
            sample.incomplete = true;
            return Ok(());
        }
    };
    if !is_tmpfs(&dir)? {
        return Ok(());
    }
    match open_small(&dir, OsStr::new(CLAIM)) {
        Ok(Some(_)) => sample.walk(&dir, limit),
        Ok(None) => {}
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            sample.incomplete = true;
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
