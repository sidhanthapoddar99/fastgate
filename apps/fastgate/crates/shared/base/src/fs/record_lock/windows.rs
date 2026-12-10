use crate::fs::file;
use crate::fs::windows_rules::{self as rules, LockFailure};
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use winsafe::{HFILE, co, guard::CloseHandleGuard};

/// The second handle that holds a record's lock. Dropping it closes the handle, which releases
/// the lock.
pub(super) struct Holder(CloseHandleGuard<HFILE>);

impl std::fmt::Debug for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Holder")
    }
}

impl Holder {
    pub(super) fn wait(file: &File, path: &Path) -> io::Result<Holder> {
        let holder = Holder(open_same(file, path)?);
        loop {
            match holder.take() {
                Ok(()) => return Ok(holder),
                Err(TryLockError::WouldBlock) => winsafe::Sleep(10),
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
    }

    pub(super) fn try_take(file: &File, path: &Path) -> Result<Holder, TryLockError> {
        let holder = Holder(open_same(file, path).map_err(TryLockError::Error)?);
        holder.take().map(|()| holder)
    }

    fn take(&self) -> Result<(), TryLockError> {
        match self
            .0
            .LockFile(rules::RECORD_LOCK_OFFSET, rules::RECORD_LOCK_LENGTH)
        {
            // The lock lives as long as the handle; closing the handle releases it.
            Ok(guard) => {
                std::mem::forget(guard);
                Ok(())
            }
            Err(e) => {
                let error = io::Error::from_raw_os_error(e.raw() as i32);
                match rules::lock_failure(error.raw_os_error()) {
                    LockFailure::Held => Err(TryLockError::WouldBlock),
                    LockFailure::Failed => Err(TryLockError::Error(error)),
                }
            }
        }
    }
}

pub(super) fn held_by_another(file: &File, path: &Path) -> io::Result<bool> {
    let probe = open_same(file, path)?;
    match probe.LockFile(rules::RECORD_LOCK_OFFSET, rules::RECORD_LOCK_LENGTH) {
        Ok(guard) => {
            drop(guard);
            Ok(false)
        }
        Err(e) => {
            let error = io::Error::from_raw_os_error(e.raw() as i32);
            match rules::lock_failure(error.raw_os_error()) {
                LockFailure::Held => Ok(true),
                LockFailure::Failed => Err(error),
            }
        }
    }
}

/// A second handle on the file `path` names, refused unless it is the same file as `file`.
fn open_same(file: &File, path: &Path) -> io::Result<CloseHandleGuard<HFILE>> {
    let name = path
        .to_str()
        .ok_or_else(|| io::Error::other("the path is not Unicode"))?;
    let (handle, _) = HFILE::CreateFile(
        name,
        co::GENERIC::READ,
        Some(co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE),
        None,
        co::DISPOSITION::OPEN_EXISTING,
        co::FILE_ATTRIBUTE::NORMAL,
        Some(co::FILE_FLAG::OPEN_REPARSE_POINT),
        None,
        None,
    )
    .map_err(|e| io::Error::from_raw_os_error(e.raw() as i32))?;
    let info = handle
        .GetFileInformationByHandle()
        .map_err(|e| io::Error::from_raw_os_error(e.raw() as i32))?;
    let ours = file::id_from_file(file)?;
    if u64::from(info.dwVolumeSerialNumber) != ours.device || info.nFileIndex() != ours.inode {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the record was replaced while it was opened",
        ));
    }
    Ok(handle)
}
