//! Ordinary pass records use file locking on platforms without directory locking.

use super::{Disable, Enable, LockMode, Policy, Pruned, QueueIdle, Status};
use fastgate_base::fs::file;
use fastgate_base::fs::{atomic, regular};
use fastgate_store::{Home, ProjectId};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    time::{Instant, SystemTime},
};

/// No pruning worker can retire this run on this platform.
pub struct RunActivity;

impl RunActivity {
    pub fn start(_: &Home, _: &ProjectId) -> io::Result<Self> {
        Ok(Self)
    }
}

pub fn status(_: &Home, _: Option<&ProjectId>) -> io::Result<Vec<Status>> {
    Err(unavailable())
}

pub fn results_bytes(_: &Home, _: &ProjectId) -> io::Result<u64> {
    Err(unavailable())
}

pub fn enable(_: &Home, _: &ProjectId, _: &str) -> io::Result<Enable> {
    Err(unavailable())
}

pub fn enable_with(
    _: &Home,
    _: &ProjectId,
    _: &str,
    _: impl FnOnce(Option<&Disable>) -> io::Result<()>,
) -> io::Result<Enable> {
    Err(unavailable())
}

pub fn prune(
    _: &Home,
    _: Option<&ProjectId>,
    _: Policy,
    _: bool,
    _: SystemTime,
    _: QueueIdle,
) -> io::Result<BTreeMap<String, Pruned>> {
    Err(unavailable())
}

pub fn prune_automatically(
    _: &Home,
    _: &ProjectId,
    _: QueueIdle,
    _: impl FnOnce() -> io::Result<Policy> + Send + 'static,
    _: impl FnOnce(Instant, SystemTime) -> io::Result<()>,
    _: impl FnOnce(u64, Instant, SystemTime) -> io::Result<()>,
) -> io::Result<()> {
    Ok(())
}

pub fn record_disable(path: &Path, name: Option<&str>, reason: &str) -> io::Result<()> {
    with_ordinary(path, LockMode::Exclusive, |path| {
        record_disable_locked(path, name, reason)
    })?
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

pub fn reset_generation(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    regular::read(&path.with_file_name(format!("reset-{name}")), 16 << 10)
        .map_err(|error| io::Error::other(format!("{error:?}")))
}

pub(crate) fn write_ordinary(path: &Path, bytes: &[u8]) -> io::Result<()> {
    with_ordinary(path, LockMode::Shared, |path| {
        let _ = atomic::write(path, bytes).map_err(io::Error::other)?;
        Ok(())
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
        LockMode::TryShared => lock.try_lock_shared().map_err(io::Error::from)?,
    }
    let guard = fastgate_base::fs::flock::FileLock::from_locked(lock);
    if file::id_from_file(&directory)? != file::id_from_file(&regular::open_plain_dir(folder)?)?
        || file::id_from_file(guard.file())? != file::id_from_file(&open_lock(&lock_path)?)?
    {
        return Err(io::Error::other("the results folder changed while locking"));
    }
    Ok(update(path))
}

fn open_lock(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(
            rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32,
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let lock = options.open(path)?;
    let metadata = lock.metadata()?;
    if !metadata.is_file() || file::is_link(&metadata) {
        return Err(io::Error::other("the results lock is not a regular file"));
    }
    Ok(lock)
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "verified result-cache maintenance is unavailable on this platform",
    )
}
