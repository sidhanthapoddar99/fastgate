//! Ordinary pass records use file locking on platforms without directory locking.

use super::{LockMode, Policy, Pruned, Status};
use fastgate_base::fs::{atomic, file, flock, regular};
use fastgate_store::{Home, ProjectId};
use std::{collections::BTreeMap, io, path::Path};

pub fn status(_: &Home, _: Option<&ProjectId>) -> io::Result<Vec<Status>> {
    Err(unavailable())
}

pub fn prune(
    _: &Home,
    _: Option<&ProjectId>,
    _: Policy,
    _: bool,
) -> io::Result<BTreeMap<String, Pruned>> {
    Err(unavailable())
}

pub(crate) fn record_disable_locked(
    path: &Path,
    name: Option<&str>,
    reason: &str,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(&serde_json::json!({ "name": name, "reason": reason }))?;
    let _ = atomic::create_new(path, &bytes).map_err(io::Error::other)?;
    Ok(())
}

pub(crate) fn write_ordinary(path: &Path, bytes: &[u8]) -> io::Result<()> {
    with_ordinary(path, LockMode::Shared, |path| {
        atomic::write_unflushed(path, bytes).map_err(io::Error::other)
    })?
}

pub(crate) fn with_ordinary<T>(
    path: &Path,
    mode: LockMode,
    update: impl FnOnce(&Path) -> T,
) -> io::Result<T> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let directory = regular::open_plain_dir(folder)?;
    let lock_path = folder.join(".ordinary.lock");
    let lock = open_lock(&lock_path)?;
    match mode {
        LockMode::Shared => lock.lock_shared()?,
        LockMode::Exclusive => lock.lock()?,
        LockMode::TryExclusive => lock.try_lock().map_err(io::Error::from)?,
        LockMode::TryShared => lock.try_lock_shared().map_err(io::Error::from)?,
    }
    let guard = flock::FileLock::from_locked(lock);
    if file::id_from_file(&directory)? != file::id_from_file(&regular::open_plain_dir(folder)?)?
        || file::id_from_file(guard.file())? != file::id_from_file(&open_lock(&lock_path)?)?
    {
        return Err(io::Error::other("the results folder changed while locking"));
    }
    Ok(update(path))
}

fn open_lock(path: &Path) -> io::Result<std::fs::File> {
    flock::open_private_lock(path, "the results lock is not a regular file")
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "verified result-cache maintenance is unavailable on this platform",
    )
}
