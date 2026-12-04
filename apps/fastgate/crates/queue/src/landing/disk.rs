use crate::bounded_io::{self, READ_TIMEOUT};
use crate::store::io as fault;
use fastgate_diag::Result;
use fastgate_home::{atomic, flock::FileLock};
use rustix::fs::{self, Mode, OFlags};
use serde::{Serialize, de::DeserializeOwned};
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) const ENTRY_BYTES: usize = 64 * 1024;
pub(super) const JOURNAL_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn lock(path: &Path) -> Result<FileLock> {
    let flags =
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = regular(path, flags).map_err(|e| fault(path, "opened", &e))?;
    FileLock::exclusive(file).map_err(|e| fault(path, "locked", &e))
}

pub(super) fn held(path: &Path) -> Result<bool> {
    let flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match regular(path, flags) {
        Ok(file) => file,
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(why) => return Err(fault(path, "opened", &why)),
    };
    match FileLock::try_exclusive(file) {
        Ok(_) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(why)) => Err(fault(path, "probed", &why)),
    }
}

pub(super) fn read<T: DeserializeOwned>(path: &Path, limit: usize) -> Result<Option<T>> {
    let name = path.to_path_buf();
    let bytes = bounded_io::with_deadline(move || read_file(&name, limit))
        .map_err(|e| fault(path, "read", &e))?;
    bytes
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|e| invalid(path, "decoded", e)))
        .transpose()
}

fn read_file(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match regular(path, flags) {
        Ok(file) => bounded_io::bytes(file, limit, READ_TIMEOUT).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn regular(path: &Path, flags: OFlags) -> io::Result<File> {
    let file = File::from(fs::open(path, flags, Mode::RUSR | Mode::WUSR)?);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::Error::other("it must be a regular file of this user"));
    }
    Ok(file)
}

pub(super) fn encode(path: &Path, value: &impl Serialize, limit: usize) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|e| invalid(path, "encoded", e))?;
    if bytes.len() > limit {
        return Err(invalid(
            path,
            "encoded",
            format!("larger than {limit} bytes"),
        ));
    }
    Ok(bytes)
}

fn invalid(path: &Path, action: &str, cause: impl ToString) -> Box<fastgate_diag::Diagnostic> {
    fault(
        path,
        action,
        &io::Error::new(io::ErrorKind::InvalidData, cause.to_string()),
    )
}

pub(super) fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    // A completed rename is already visible. Repeating the transaction would assign a new ID.
    let _written = atomic::write(path, bytes)?;
    Ok(())
}
