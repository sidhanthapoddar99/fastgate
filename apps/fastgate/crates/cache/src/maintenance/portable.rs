//! A platform without a pinned cleanup backend does not publish or retire cache entries.

use super::{Disable, Enable, LockMode, Policy, Pruned, Status};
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
) -> io::Result<BTreeMap<String, Pruned>> {
    Err(unavailable())
}

pub fn prune_automatically(
    _: &Home,
    _: &ProjectId,
    _: impl FnOnce() -> io::Result<Policy> + Send + 'static,
    _: impl FnOnce(Instant, SystemTime) -> io::Result<()>,
    _: impl FnOnce(u64, Instant, SystemTime) -> io::Result<()>,
) -> io::Result<()> {
    Ok(())
}

pub fn record_disable(_: &Path, _: Option<&str>, _: &str) -> io::Result<()> {
    Err(unavailable())
}

pub(crate) fn record_disable_locked(_: &Path, _: Option<&str>, _: &str) -> io::Result<()> {
    Err(unavailable())
}

pub fn reset_generation(_: &Path) -> io::Result<Option<Vec<u8>>> {
    Err(unavailable())
}

pub(crate) fn write_ordinary(_: &Path, _: &[u8]) -> io::Result<()> {
    Err(unavailable())
}

pub(crate) fn with_ordinary<T>(_: &Path, _: LockMode, _: impl FnOnce(&Path) -> T) -> io::Result<T> {
    Err(unavailable())
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "verified result-cache maintenance is unavailable on this platform",
    )
}
