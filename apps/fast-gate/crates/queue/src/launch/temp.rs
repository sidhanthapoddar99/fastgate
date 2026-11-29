//! Temporary files of an owned launch. The lock protects the live writer. The boot and tree in the
//! claim protect its descendants if the launcher dies. Recovery only removes marked directories.

mod tree;

use crate::machine::{self, procs};
use crate::model::{FORMAT, Registration};
use crate::store::{Presence, populated};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs::{DirBuilder, File};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

const CLAIM: &str = ".fastgate-claim";
const DATA: &str = "data";
const SCRATCH: &str = "scratch";
const PREFIX: &str = "run-";
pub(crate) const CONTROL_ENV: &str = "FG_TEMP_CONTROL";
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

#[derive(Debug, Serialize, Deserialize)]
struct Claim {
    format: u32,
    boot: String,
    registration: Registration,
    device: u64,
    inode: u64,
    owner: Owner,
}

/// Peaks sampled while the run owned its temporary files. The kernel's shmem value includes
/// charged pages from unlinked files and other shared memory objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TempUsage {
    pub tmpdir_peak_bytes: u64,
    pub scratch_peak_bytes: u64,
    pub shmem_peak_bytes: Option<u64>,
    pub tmpdir_limit_bytes: u64,
    pub scratch_limit_bytes: u64,
}

impl TempUsage {
    pub(super) fn from_line(rest: &str) -> Option<Self> {
        let values: Vec<_> = rest.split_whitespace().collect();
        let [tmp, scratch, shmem, tmp_limit, scratch_limit] = values.as_slice() else {
            return None;
        };
        Some(Self {
            tmpdir_peak_bytes: tmp.parse().ok()?,
            scratch_peak_bytes: scratch.parse().ok()?,
            shmem_peak_bytes: match *shmem {
                "-" => None,
                s => Some(s.parse().ok()?),
            },
            tmpdir_limit_bytes: tmp_limit.parse().ok()?,
            scratch_limit_bytes: scratch_limit.parse().ok()?,
        })
    }

    pub(super) fn line(self) -> String {
        let shmem = self
            .shmem_peak_bytes
            .map_or_else(|| "-".to_owned(), |n| n.to_string());
        format!(
            "tmpfs {} {} {shmem} {} {}",
            self.tmpdir_peak_bytes,
            self.scratch_peak_bytes,
            self.tmpdir_limit_bytes,
            self.scratch_limit_bytes
        )
    }

    pub fn summary(self) -> String {
        let bytes = crate::bytes;
        let shmem = self
            .shmem_peak_bytes
            .map_or_else(|| "unmeasured".to_owned(), bytes);
        format!(
            "tmpfs peaks: TMPDIR {} of {}, runner scratch {} of {}, cgroup shmem {shmem}",
            bytes(self.tmpdir_peak_bytes),
            bytes(self.tmpdir_limit_bytes),
            bytes(self.scratch_peak_bytes),
            bytes(self.scratch_limit_bytes),
        )
    }
}

pub(super) struct TempRun {
    path: PathBuf,
    root: OwnedFd,
    directory: OwnedFd,
    _lock: File,
    claim: Claim,
    usage: TempUsage,
}

impl TempRun {
    pub(super) fn root() -> io::Result<PathBuf> {
        let path = Path::new("/tmp").join(format!(".fastgate-{}", uid()));
        let parent = tree::open_dir(Path::new("/tmp"))?;
        if !is_tmpfs(&parent)? {
            return Err(io::Error::other("/tmp is not RAM-backed tmpfs"));
        }
        private_dir(&path)?;
        let root = tree::open_dir(&path)?;
        check_private(&root)?;
        if !is_tmpfs(&root)? {
            return Err(io::Error::other("fast-gate's /tmp directory is not tmpfs"));
        }
        Ok(path)
    }

    pub(super) fn start(
        root: &Path,
        registration: Registration,
        owner: Owner,
        budget: u64,
    ) -> io::Result<Self> {
        let handle = tree::open_dir(root)?;
        check_private(&handle)?;
        let temp = tempfile::Builder::new()
            .prefix(PREFIX)
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(root)?;
        let name = temp
            .path()
            .file_name()
            .ok_or_else(|| io::Error::other("invalid temp name"))?;
        let directory = tree::subdir(&handle, name)?;
        check_private(&directory)?;
        let stat = fs::fstat(&directory)?;
        let claim = Claim {
            format: FORMAT,
            boot: crate::store::boot_id()
                .map_err(|d| io::Error::other(d.cause))?
                .into(),
            registration,
            device: stat.st_dev,
            inode: stat.st_ino,
            owner,
        };
        let mut lock = File::from(fs::openat(
            &directory,
            CLAIM,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        lock.lock()?;
        lock.write_all(&serde_json::to_vec(&claim)?)?;
        for name in [DATA, SCRATCH] {
            fs::mkdirat(&directory, name, Mode::RWXU)?;
        }
        let usage = TempUsage {
            tmpdir_peak_bytes: 0,
            scratch_peak_bytes: 0,
            shmem_peak_bytes: None,
            tmpdir_limit_bytes: (budget / 4).clamp(1, 2048 * MIB),
            scratch_limit_bytes: (budget / 10).clamp(1, 256 * MIB),
        };
        Ok(Self {
            path: temp.keep(),
            root: handle,
            directory,
            _lock: lock,
            claim,
            usage,
        })
    }

    pub(super) fn env(&self, command: &mut std::process::Command) {
        command
            .env("TMPDIR", self.path.join(DATA))
            .env(CONTROL_ENV, &self.path);
    }

    pub(super) fn sample(&mut self) -> io::Result<Option<String>> {
        let limit = self.usage.tmpdir_limit_bytes;
        let used = match tree::subdir(&self.directory, OsStr::new(DATA)) {
            Ok(data) => tree::allocated(&data, limit)?,
            Err(rustix::io::Errno::NOENT) => 0,
            Err(e) => return Err(e.into()),
        };
        self.usage.tmpdir_peak_bytes = self.usage.tmpdir_peak_bytes.max(used);
        let scratch = self.usage.scratch_limit_bytes;
        let used_scratch = registered_usage(&self.directory, scratch)?;
        self.usage.scratch_peak_bytes = self.usage.scratch_peak_bytes.max(used_scratch);
        self.usage.shmem_peak_bytes = self.usage.shmem_peak_bytes.max(self.claim.owner.shmem());
        Ok(exceeded("TMPDIR", used, limit)
            .or_else(|| exceeded("runner scratch", used_scratch, scratch)))
    }

    pub(super) fn finish(&self) -> io::Result<TempUsage> {
        let name = self
            .path
            .file_name()
            .ok_or_else(|| io::Error::other("invalid temp name"))?;
        remove_owned(&self.root, name, &self.directory)?;
        Ok(self.usage)
    }
}

fn exceeded(name: &str, used: u64, cap: u64) -> Option<String> {
    (used > cap).then(|| {
        format!(
            "{name} memory cap exceeded: sampled {} against {}",
            crate::bytes(used),
            crate::bytes(cap)
        )
    })
}

fn private_dir(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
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
        if !name.as_encoded_bytes().starts_with(PREFIX.as_bytes())
            || entry.file_type() != FileType::Directory
        {
            continue;
        }
        if let Err(why) = sweep_one(&root, name, boot) {
            eprintln!(
                "fast-gate: could not sweep claimed temporary folder {}: {why}",
                name.to_string_lossy()
            );
        }
    }
    Ok(())
}

fn sweep_one(root: &OwnedFd, name: &OsStr, boot: &str) -> io::Result<()> {
    let directory = match tree::subdir(root, name) {
        Ok(directory) => directory,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    check_private(&directory)?;
    let Some((marker, claim)) = read_claim(&directory)? else {
        return Ok(());
    };
    match fs::flock(&marker, fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(rustix::io::Errno::WOULDBLOCK) => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    if claim.boot == boot && !claim.owner.ended() {
        return Ok(());
    }
    remove_owned(root, name, &directory)
}

fn read_claim(directory: &OwnedFd) -> io::Result<Option<(File, Claim)>> {
    let Some(marker) = open_small(directory, OsStr::new(CLAIM))? else {
        return Ok(None);
    };
    let bytes = crate::bounded_io::bytes(&marker, 4096, crate::bounded_io::READ_TIMEOUT)?;
    let Ok(claim) = serde_json::from_slice::<Claim>(&bytes) else {
        return Ok(None);
    };
    let stat = fs::fstat(directory)?;
    let boot = &claim.boot;
    let matches = claim.format == FORMAT
        && claim.device == stat.st_dev
        && claim.inode == stat.st_ino
        && boot.len() == 36
        && boot.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    Ok(matches.then_some((marker, claim)))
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

fn remove_owned(root: &OwnedFd, name: &OsStr, directory: &OwnedFd) -> io::Result<()> {
    let still_named = || {
        let live = fs::fstat(directory)?;
        let named = fs::statat(root, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if live.st_dev != named.st_dev || live.st_ino != named.st_ino {
            return Err(rustix::io::Errno::STALE);
        }
        Ok(())
    };
    still_named()?;
    tree::clear(directory, Some(CLAIM))?;
    still_named()?;
    tree::unlink(directory, OsStr::new(CLAIM), AtFlags::empty())?;
    tree::unlink(root, name, AtFlags::REMOVEDIR)
}

/// The runner registers the actual scratch directory, which may differ across logins and fixtures.
pub(crate) fn register_scratch(registration: &Registration, path: &Path) -> io::Result<()> {
    let control = std::env::var_os(CONTROL_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("the enclosing run has no RAM temporary claim"))?;
    let root = TempRun::root()?;
    let name = control
        .file_name()
        .filter(|n| {
            control.parent() == Some(root.as_path())
                && n.as_encoded_bytes().starts_with(PREFIX.as_bytes())
        })
        .ok_or_else(|| io::Error::other("invalid temporary control directory"))?;
    let directory = tree::subdir(&tree::open_dir(&root)?, name)?;
    let Some((_, claim)) = read_claim(&directory)? else {
        return Err(io::Error::other("the temporary directory has no claim"));
    };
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

fn registered_usage(parent: &OwnedFd, limit: u64) -> io::Result<u64> {
    let scratch = tree::subdir(parent, OsStr::new(SCRATCH))?;
    let mut total = 0u64;
    for record in Dir::read_from(&scratch)? {
        let record = record?;
        if !matches!(
            record.file_type(),
            FileType::RegularFile | FileType::Unknown
        ) {
            continue;
        }
        let name = OsStr::from_bytes(record.file_name().to_bytes());
        let Some(file) = open_small(&scratch, name)? else {
            continue;
        };
        let bytes = crate::bounded_io::bytes(file, 4096, crate::bounded_io::READ_TIMEOUT)?;
        let path = Path::new(OsStr::from_bytes(&bytes));
        if !path.is_absolute() || path.file_name() != Some(name) {
            continue;
        }
        let dir = match tree::open_dir(path) {
            Ok(dir) => dir,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(e) => return Err(e.into()),
        };
        if !is_tmpfs(&dir)? || open_small(&dir, OsStr::new(CLAIM))?.is_none() {
            continue;
        }
        total = total.saturating_add(tree::allocated(&dir, limit.saturating_sub(total))?);
        if total > limit {
            break;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests;
