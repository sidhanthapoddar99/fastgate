//! Temporary files of an owned launch. The lock protects the live writer. The boot and tree in the
//! claim protect its descendants if the launcher dies. Recovery only removes marked directories.

mod claim;
mod read;
mod tree;
mod usage;

use claim::Claim;
pub use read::{FreshTemp, TempDirectories};
pub use usage::TempUsage;
use usage::{ChargeSource, Root};

use crate::machine::{self, procs};
use crate::model::{FORMAT, Registration, TempLimits};
use crate::store::{Presence, populated};
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const CLAIM: &str = ".fastgate-claim";
const DATA: &str = "data";
const SCRATCH: &str = "scratch";
const LOGS: &str = "logs";
const PREFIX: &str = "run-";
pub(crate) const CONTROL_ENV: &str = "FG_TEMP_CONTROL";
pub const TMPFS_DIR_ENV: &str = "FASTGATE_TMPFS_DIR";
#[cfg(test)]
const MIB: u64 = 1 << 20;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Owner {
    Slice(PathBuf),
    Group(u32, u64),
}

impl Owner {
    fn ended(&self) -> bool {
        match self {
            Self::Slice(path) => populated(path) == Ok(false),
            Self::Group(pid, birth) => procs::group_presence(*pid, *birth) == Presence::Absent,
        }
    }

    fn shmem(&self) -> Option<u64> {
        let Self::Slice(path) = self else { return None };
        let stat = crate::bounded_io::text(&path.join("memory.stat")).ok()?;
        machine::parse::keyed(&stat, "shmem")
    }
}

pub(super) struct TempBudget {
    limits: TempLimits,
    charged_bytes: u64,
    charge_source: ChargeSource,
}

impl TempBudget {
    pub(super) fn new(limits: TempLimits, grant: u64, memory_max: Option<u64>) -> Self {
        let (charged_bytes, charge_source) = memory_max
            .map_or((grant, ChargeSource::Lease), |max| {
                (max, ChargeSource::MemoryMax)
            });
        Self {
            limits: TempLimits {
                tmpdir: limits.tmpdir.min(charged_bytes),
                scratch: limits.scratch.min(charged_bytes),
            },
            charged_bytes,
            charge_source,
        }
    }
}

pub(super) struct TempRun {
    path: PathBuf,
    root: OwnedFd,
    directory: OwnedFd,
    _lock: fastgate_store::flock::FileLock,
    claim: Claim,
    usage: TempUsage,
    budget: TempBudget,
}

impl TempRun {
    pub(super) fn root() -> io::Result<PathBuf> {
        open_root(true).map(|(path, _)| path)
    }

    pub(super) fn start(
        root: &Path,
        registration: Registration,
        owner: Owner,
        budget: TempBudget,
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
        let data = tree::subdir(&directory, OsStr::new(DATA))?;
        let current = claim.bind_data(root, &data)?;
        drop(lock);
        let usage = TempUsage::new(budget.limits.tmpdir, budget.limits.scratch);
        Ok(Self {
            path: root.join(claim.name()),
            root: handle,
            directory,
            _lock: current,
            claim,
            usage,
            budget,
        })
    }

    pub(super) fn env(&self, command: &mut std::process::Command) {
        command
            .env("TMPDIR", self.path.join(DATA))
            .env(CONTROL_ENV, &self.path);
    }

    pub(super) fn sample(&mut self) -> io::Result<Option<String>> {
        let tmpdir = self.sample_tmpdir();
        let scratch =
            registered_usage(&self.directory, &self.path, self.usage.scratch_limit_bytes)?;
        self.usage.shmem_peak_bytes = self.usage.shmem_peak_bytes.max(self.claim.owner.shmem());
        let charge = self.budget.charged_bytes;
        let source = self.budget.charge_source;
        // The existing reservation covers either root. A charge is not a measured cap breach.
        let tmp_over = self.usage.record(Root::Tmpdir, tmpdir, charge, source);
        let scratch_over = self
            .usage
            .record(Root::RunnerScratch, scratch, charge, source);
        Ok(tmp_over.or(scratch_over))
    }

    fn sample_tmpdir(&self) -> tree::Sample {
        let root = self.path.join(DATA);
        let mut sample = tree::Sample::default();
        match tree::subdir(&self.directory, OsStr::new(DATA)) {
            Ok(data) => sample.walk(&data, &root, self.usage.tmpdir_limit_bytes),
            Err(rustix::io::Errno::NOENT) => {}
            Err(_) => sample.unreadable(&root, &root),
        }
        sample
    }

    pub(super) fn finish(self) -> io::Result<TempUsage> {
        self.claim.remove(&self.root)?;
        Ok(self.usage)
    }
}

fn open_root(create: bool) -> io::Result<(PathBuf, OwnedFd)> {
    let base = std::env::var_os(TMPFS_DIR_ENV).map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    let invalid = || {
        io::Error::other(format!(
            "{} must be a private or sticky tmpfs directory",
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
    let name = format!(".fastgate-{}", uid());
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

/// Called before a new run starts, never while the admission lock is held.
pub(super) fn sweep(root: &Path) -> io::Result<()> {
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
fn verified_temp(registration: &Registration) -> io::Result<(PathBuf, OwnedFd)> {
    let (control, directory, _, claim) = read::open_claimed_control()?;
    if &claim.registration != registration {
        return Err(io::Error::other(
            "the temporary directory belongs to a different lease",
        ));
    }
    Ok((control, directory))
}

pub(crate) fn register_scratch(registration: &Registration, path: &Path) -> io::Result<()> {
    let (_, directory) = verified_temp(registration)?;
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

fn registered_usage(parent: &OwnedFd, control: &Path, limit: u64) -> io::Result<tree::Sample> {
    let mut sample = tree::Sample::default();
    if std::env::var_os(TMPFS_DIR_ENV).is_some() {
        let path = control.join(LOGS);
        match tree::subdir(parent, OsStr::new(LOGS)) {
            Ok(logs) => sample.walk(&logs, &path, limit),
            Err(_) => sample.unreadable(&path, &path),
        }
        if sample.bytes > limit {
            return Ok(sample);
        }
    }
    let registry = control.join(SCRATCH);
    let Ok(scratch) = tree::subdir(parent, OsStr::new(SCRATCH)) else {
        sample.unreadable(&registry, &registry);
        return Ok(sample);
    };
    let Ok(records) = Dir::read_from(&scratch) else {
        sample.unreadable(&registry, &registry);
        return Ok(sample);
    };
    for record in records {
        let Ok(record) = record else {
            sample.unreadable(&registry, &registry);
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
                sample.unreadable(&registry, &registry.join(name));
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
    let bytes = crate::bounded_io::bytes(file, 4096, crate::bounded_io::READ_TIMEOUT)?;
    let path = Path::new(OsStr::from_bytes(&bytes));
    if !path.is_absolute() || path.file_name() != Some(name) {
        return Ok(());
    }
    let dir = match tree::open_dir(path) {
        Ok(dir) => dir,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(_) => {
            sample.unreadable(path, path);
            return Ok(());
        }
    };
    if !is_tmpfs(&dir)? {
        return Ok(());
    }
    match open_small(&dir, OsStr::new(CLAIM)) {
        Ok(Some(_)) => sample.walk(&dir, path, limit),
        Ok(None) => {}
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            sample.unreadable(path, path);
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
