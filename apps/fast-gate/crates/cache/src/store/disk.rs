//! Results are immutable commits inside the pinned project directory.

use fast_gate_home::regular;
use rustix::{
    fd::{AsRawFd, OwnedFd},
    fs::{self, CWD, Dir, Mode, OFlags, RenameFlags, ResolveFlags},
    io::Errno,
};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    fs::File,
    io::{self, Write as _},
    path::Path,
};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const INSIDE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);
const MAX_FILES: usize = 4096;
const FAILED: &str = "failed";
const PENDING: &str = "pending";

pub(crate) struct Results(OwnedFd);

pub(crate) struct KeyLock(OwnedFd);

impl KeyLock {
    pub(super) fn failed(&self) -> io::Result<bool> {
        present(&self.0, FAILED)
    }
}

impl Drop for KeyLock {
    fn drop(&mut self) {
        let _ = fs::flock(&self.0, fs::FlockOperation::Unlock);
    }
}

impl Results {
    pub(crate) fn pin(path: &Path) -> io::Result<Self> {
        Ok(Self(fs::openat2(
            CWD,
            path,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?))
    }

    pub(crate) fn from_pinned(directory: impl std::os::fd::AsFd) -> io::Result<Self> {
        Ok(Self(directory.as_fd().try_clone_to_owned()?))
    }

    pub(super) fn read(&self, key: &str, limit: usize) -> io::Result<Option<(String, Vec<u8>)>> {
        let directory = match self.leaf(key) {
            Err(Errno::NOENT) => return Ok(None),
            other => other?,
        };
        let Some(name) = latest(&directory)? else {
            return Ok(None);
        };
        let bytes = read(&directory, &name, limit)?;
        Ok(Some((name, bytes)))
    }

    pub(super) fn publish(&self, key: &str, when: u64, bytes: &[u8]) -> io::Result<()> {
        let directory = self.ensure_leaf(key)?;
        publish(&directory, when, bytes)
    }

    pub(super) fn failed(&self, key: &str) -> io::Result<bool> {
        let directory = match self.leaf(key) {
            Err(Errno::NOENT) => return Ok(false),
            other => other?,
        };
        present(&directory, FAILED)
    }

    pub(super) fn refuses_attempt(&self, lock: &KeyLock) -> io::Result<bool> {
        Ok(lock.failed()? || present(&lock.0, PENDING)?)
    }

    pub(super) fn reserve_attempt(&self, family: &str) -> io::Result<OwnedFd> {
        let lock = self.lock_key(family)?;
        if self.refuses_attempt(&lock)? {
            return Err(io::Error::other(
                "a prior execution left this result in refusal",
            ));
        }
        let fd = &lock.0;
        fs::mkdirat(fd, PENDING, Mode::RWXU)?;
        fs::fsync(fd)?;
        fs::fsync(&self.0)?;
        Ok(fs::openat2(fd, PENDING, DIRECTORY, Mode::empty(), INSIDE)?)
    }

    pub(super) fn clear_attempt(&self, family: &str, pending: &OwnedFd) -> io::Result<()> {
        let lock = self.lock_key(family)?;
        let fd = &lock.0;
        let current = fs::openat2(fd, PENDING, DIRECTORY, Mode::empty(), INSIDE)?;
        let id = |fd: &OwnedFd| fs::fstat(fd).map(|stat| (stat.st_dev, stat.st_ino));
        if id(&current)? != id(pending)? {
            return Err(Errno::STALE.into());
        }
        fs::unlinkat(fd, PENDING, fs::AtFlags::REMOVEDIR)?;
        fs::fsync(fd)?;
        Ok(())
    }

    pub(super) fn mark_failure(&self, key: &str) -> io::Result<()> {
        let lock = self.lock_key(key)?;
        let directory = &lock.0;
        match fs::mkdirat(directory, FAILED, Mode::RUSR | Mode::XUSR) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(why) => return Err(why.into()),
        }
        fs::fsync(directory)?;
        fs::fsync(&self.0)?;
        Ok(())
    }

    pub(crate) fn lock_key(&self, key: &str) -> io::Result<KeyLock> {
        lock(self.ensure_leaf(key)?)
    }

    pub(crate) fn lock_existing(&self, key: &str) -> io::Result<KeyLock> {
        lock(self.leaf(key)?)
    }

    fn ensure_leaf(&self, key: &str) -> io::Result<OwnedFd> {
        match fs::mkdirat(&self.0, key, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(why) => return Err(why.into()),
        }
        Ok(self.leaf(key)?)
    }

    fn leaf(&self, key: &str) -> Result<OwnedFd, Errno> {
        fs::openat2(&self.0, key, DIRECTORY, Mode::empty(), INSIDE)
    }
}

impl std::os::fd::AsFd for KeyLock {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

fn lock(directory: OwnedFd) -> io::Result<KeyLock> {
    fs::flock(&directory, fs::FlockOperation::NonBlockingLockExclusive)?;
    Ok(KeyLock(directory))
}

fn present(directory: &OwnedFd, name: &str) -> io::Result<bool> {
    match fs::statat(directory, name, fs::AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(why) => Err(why.into()),
    }
}

fn publish(directory: &OwnedFd, when: u64, bytes: &[u8]) -> io::Result<()> {
    let name = name(when, bytes);
    let procdir = format!("/proc/self/fd/{}", directory.as_raw_fd());
    let mut pending = tempfile::NamedTempFile::new_in(procdir)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    let filename = pending
        .path()
        .file_name()
        .ok_or(io::ErrorKind::InvalidInput)?;
    match fs::renameat_with(
        directory,
        filename,
        directory,
        &name,
        RenameFlags::NOREPLACE,
    ) {
        Ok(()) => fs::fsync(directory).map_err(Into::into),
        Err(Errno::EXIST) if read(directory, &name, bytes.len())? == bytes => Ok(()),
        Err(why) => Err(why.into()),
    }
}

pub(super) fn name(when: u64, bytes: &[u8]) -> String {
    let mut name = format!("{when:020}-");
    for byte in Sha256::digest(bytes) {
        write!(name, "{byte:02x}").expect("writing to a string");
    }
    name
}

fn latest(directory: &OwnedFd) -> io::Result<Option<String>> {
    let mut newest: Option<String> = None;
    for (index, entry) in Dir::read_from(directory)?.enumerate() {
        if index >= MAX_FILES {
            return Err(io::Error::other("too many receipts for one result"));
        }
        let entry = entry?;
        let Ok(candidate) = entry.file_name().to_str() else {
            continue;
        };
        if valid_name(candidate) && newest.as_deref().is_none_or(|name| candidate > name) {
            newest = Some(candidate.to_owned());
        }
    }
    Ok(newest)
}

pub(crate) fn valid_name(name: &str) -> bool {
    name.split_once('-').is_some_and(|(when, digest)| {
        when.len() == 20
            && when.bytes().all(|c| c.is_ascii_digit())
            && digest.len() == 64
            && digest.bytes().all(|c| c.is_ascii_hexdigit())
    })
}

fn read(directory: &OwnedFd, name: &str, limit: usize) -> io::Result<Vec<u8>> {
    let file = File::from(fs::openat2(
        directory,
        name,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        INSIDE,
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("the result receipt is not a regular file"));
    }
    regular::read_from(file, limit)
        .map_err(|_| io::Error::other("the result receipt could not be read"))
}
