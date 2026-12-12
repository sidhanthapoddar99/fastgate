use crate::fs::file;
use crate::fs::windows_rules::{self as rules, LockFailure};
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use winsafe::{HFILE, co, guard::CloseHandleGuard};

/// The second handle that holds a record's lock. A Windows handle cannot cross threads, so the
/// handle lives on a thread of its own, which takes the lock, then waits to be let go and closes
/// the handle, which releases the lock. Dropping the holder lets it go and waits until the handle
/// is closed, so a lock is released when its holder is gone, as on Unix.
pub(super) struct Holder {
    release: Option<mpsc::Sender<()>>,
    held: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Holder")
    }
}

/// How the holder's thread takes the lock: waiting until it is free, or once.
#[derive(Clone, Copy)]
enum Take {
    Wait,
    Once,
}

impl Holder {
    pub(super) fn wait(file: &File, path: &Path) -> io::Result<Holder> {
        Self::hold(file, path, Take::Wait).map_err(|error| match error {
            TryLockError::Error(e) => e,
            TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
        })
    }

    pub(super) fn try_take(file: &File, path: &Path) -> Result<Holder, TryLockError> {
        Self::hold(file, path, Take::Once)
    }

    fn hold(file: &File, path: &Path, how: Take) -> Result<Holder, TryLockError> {
        let ours = file::id_from_file(file).map_err(TryLockError::Error)?;
        let path: PathBuf = path.to_owned();
        let (taken, told) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let held = std::thread::Builder::new()
            .name("record-lock".into())
            .spawn(move || {
                let handle = match open_same(ours, &path) {
                    Ok(handle) => handle,
                    Err(e) => {
                        let _ = taken.send(Err(TryLockError::Error(e)));
                        return;
                    }
                };
                let outcome = loop {
                    match take(&handle) {
                        Err(TryLockError::WouldBlock) if matches!(how, Take::Wait) => {
                            winsafe::Sleep(10);
                        }
                        other => break other,
                    }
                };
                let ok = outcome.is_ok();
                if taken.send(outcome).is_err() || !ok {
                    return;
                }
                // Hold the handle, and with it the lock, until the holder lets go.
                let _ = released.recv();
                drop(handle);
            })
            .map_err(TryLockError::Error)?;
        let mut holder = Holder {
            release: Some(release),
            held: Some(held),
        };
        match told.recv() {
            Ok(Ok(())) => Ok(holder),
            Ok(Err(error)) => Err(error),
            Err(_) => {
                holder.release.take();
                Err(TryLockError::Error(io::Error::other(
                    "the record lock's holder ended before it answered",
                )))
            }
        }
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.release.take();
        if let Some(held) = self.held.take() {
            let _ = held.join();
        }
    }
}

fn take(handle: &CloseHandleGuard<HFILE>) -> Result<(), TryLockError> {
    match handle.LockFile(rules::RECORD_LOCK_OFFSET, rules::RECORD_LOCK_LENGTH) {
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

/// A second handle on the file `path` names, refused unless it is the file `ours` identifies.
fn open_same(ours: file::FileId, path: &Path) -> io::Result<CloseHandleGuard<HFILE>> {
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
    if u64::from(info.dwVolumeSerialNumber) != ours.device || info.nFileIndex() != ours.inode {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the record was replaced while it was opened",
        ));
    }
    Ok(handle)
}
