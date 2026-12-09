use super::{DIRECTORY, WITHIN, dot, identity, kind, node_stat, open_at};
use crate::builds::{Identity, check_deadline};
use fastgate_base::fs::flock::FileLock;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const BUILD_LOCK: &str = ".cargo-build-lock";
const CARGO_LOCKS: [&str; 3] = [".cargo-lock", ".cargo-artifact-lock", BUILD_LOCK];

#[derive(Default)]
pub(in crate::builds) struct CargoLocks(Vec<(Identity, FileLock)>);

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
                    lock_cargo_file(dir, name, locks)?;
                }
                locked = true;
            }
        } else if kind(&node_stat(dir, name)?) == FileType::Directory {
            lock_profiles(&open_at(dir, Path::new(name), DIRECTORY)?, locks)?;
        }
    }
    Ok(())
}

fn lock_cargo_file(dir: &OwnedFd, name: &str, locks: &mut CargoLocks) -> io::Result<()> {
    check_deadline()?;
    let name = OsStr::new(name);
    let flags = LOCK_IO | OFlags::RDWR | OFlags::CREATE;
    let file = fs::openat2(dir, name, flags, Mode::RUSR | Mode::WUSR, WITHIN)?;
    let stat = fs::fstat(&file)?;
    if kind(&stat) != FileType::RegularFile {
        return Err(Errno::INVAL.into());
    }
    let id = identity(&stat);
    check_lock_name(dir, name, id)?;
    if !locks.0.iter().any(|(held, _)| *held == id) {
        let lock = FileLock::try_exclusive(file.into())?;
        check_lock_name(dir, name, id)?;
        locks.0.push((id, lock));
    }
    Ok(())
}

fn check_lock_name(dir: &OwnedFd, name: &OsStr, expected: Identity) -> io::Result<()> {
    let named = node_stat(dir, name)?;
    if kind(&named) != FileType::RegularFile {
        return Err(Errno::INVAL.into());
    }
    if identity(&named) != expected {
        return Err(Errno::STALE.into());
    }
    Ok(())
}
