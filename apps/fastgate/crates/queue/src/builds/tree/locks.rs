use super::{DIRECTORY, WITHIN, dot, ensure_owner, identity, kind, node_stat, open_at};
use crate::builds::{Identity, check_deadline};
use fastgate_home::flock::FileLock;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, FlockOperation, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const BUILD_LOCK: &str = ".cargo-build-lock";
pub(in crate::builds) const CARGO_LOCKS: [&str; 3] =
    [".cargo-lock", ".cargo-artifact-lock", BUILD_LOCK];

#[derive(Default)]
pub(in crate::builds) struct CargoLocks(Vec<(Identity, FileLock)>);

#[derive(Clone, Copy)]
enum LockAccess {
    Create,
    Existing,
    Owned,
}

const LOCK_IO: OFlags = OFlags::CLOEXEC
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOFOLLOW);

pub(super) fn lock_profiles(dir: &OwnedFd, locks: &mut CargoLocks) -> io::Result<()> {
    let mut locked = false;
    for entry in Dir::read_from(dir)? {
        check_deadline()?;
        let entry = entry?;
        if dot(entry.file_name()) {
            continue;
        }
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if CARGO_LOCKS.iter().any(|lock| name == OsStr::new(lock)) {
            if !locked {
                for name in CARGO_LOCKS {
                    lock_cargo_file(dir, name, locks, LockAccess::Create)?;
                }
                locked = true;
            }
        } else if kind(&node_stat(dir, name)?) == FileType::Directory {
            lock_profiles(&open_at(dir, Path::new(name), DIRECTORY)?, locks)?;
        }
    }
    Ok(())
}

impl CargoLocks {
    pub(in crate::builds) fn profile(dir: &OwnedFd, create: bool) -> io::Result<Self> {
        let access = if create {
            LockAccess::Create
        } else {
            LockAccess::Existing
        };
        Self::with_access(dir, access)
    }

    pub(in crate::builds) fn owned_profile(dir: &OwnedFd) -> io::Result<Self> {
        Self::with_access(dir, LockAccess::Owned)
    }

    pub(in crate::builds) fn owned_build_profile(dir: &OwnedFd) -> io::Result<Self> {
        let mut locks = Self::default();
        // In a split layout Cargo holds the build lock in the intermediate profile.
        // The other locks normally live in the final output profile.
        for name in CARGO_LOCKS {
            match lock_cargo_file(dir, name, &mut locks, LockAccess::Owned) {
                Err(error) if name != BUILD_LOCK && error.kind() == io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
        Ok(locks)
    }

    fn with_access(dir: &OwnedFd, access: LockAccess) -> io::Result<Self> {
        let mut locks = Self(Vec::new());
        for name in CARGO_LOCKS {
            lock_cargo_file(dir, name, &mut locks, access)?;
        }
        Ok(locks)
    }
}

fn lock_cargo_file(
    dir: &OwnedFd,
    name: &str,
    locks: &mut CargoLocks,
    access: LockAccess,
) -> io::Result<()> {
    check_deadline()?;
    let name = OsStr::new(name);
    let owned = matches!(access, LockAccess::Owned);
    if owned {
        check_lock(&node_stat(dir, name)?, name, true)?;
    }
    let (flags, mode) = if matches!(access, LockAccess::Create) {
        (
            LOCK_IO | OFlags::RDWR | OFlags::CREATE,
            Mode::RUSR | Mode::WUSR,
        )
    } else {
        (LOCK_IO | OFlags::RDONLY, Mode::empty())
    };
    let file = fs::openat2(dir, name, flags, mode, WITHIN)?;
    let stat = fs::fstat(&file)?;
    let id = identity(&stat);
    check_lock(&stat, name, owned)?;
    check_lock_name(dir, name, id, owned)?;
    if !locks.0.iter().any(|(held, _)| *held == id) {
        locks.0.push((id, hold_lock(file, dir, name, id, owned)?));
    }
    Ok(())
}

pub(in crate::builds) fn lock_owned(
    dir: &OwnedFd,
    name: &OsStr,
    expected: Identity,
) -> io::Result<FileLock> {
    check_deadline()?;
    let file = open_at(dir, Path::new(name), LOCK_IO | OFlags::RDONLY)?;
    lock_opened_owned(file, dir, name, expected)
}

pub(in crate::builds) fn lock_opened_owned(
    file: OwnedFd,
    dir: &OwnedFd,
    name: &OsStr,
    expected: Identity,
) -> io::Result<FileLock> {
    let stat = fs::fstat(&file)?;
    check_lock(&stat, name, true)?;
    if identity(&stat) != expected {
        return Err(Errno::STALE.into());
    }
    check_lock_name(dir, name, expected, true)?;
    hold_lock(file, dir, name, expected, true)
}

fn hold_lock(
    file: OwnedFd,
    dir: &OwnedFd,
    name: &OsStr,
    expected: Identity,
    owned: bool,
) -> io::Result<FileLock> {
    fs::flock(&file, FlockOperation::NonBlockingLockExclusive)?;
    let lock = FileLock::from_locked(file.into());
    check_lock_name(dir, name, expected, owned)?;
    Ok(lock)
}

fn check_lock_name(dir: &OwnedFd, name: &OsStr, expected: Identity, owned: bool) -> io::Result<()> {
    let named = node_stat(dir, name)?;
    check_lock(&named, name, owned)?;
    if identity(&named) != expected {
        return Err(Errno::STALE.into());
    }
    Ok(())
}

fn check_lock(stat: &Stat, name: &OsStr, owned: bool) -> io::Result<()> {
    if owned {
        ensure_owner(stat, Path::new(name))?;
    }
    if kind(stat) != FileType::RegularFile {
        return Err(Errno::INVAL.into());
    }
    Ok(())
}
