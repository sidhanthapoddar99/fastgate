//! Prove which private temporary directories belong to the enclosing launch.

use super::folder::QUEUE_PREFIX;
use super::*;
use fastgate_base::fs::flock::FileLock;
use std::fs::TryLockError;

/// The folder that stages this run's logs in RAM. They count toward the enclosing grant's runner
/// scratch limit, so the claim must hold this scope, have a live owner and own `TMPDIR`.
pub fn staging_logs() -> io::Result<Option<PathBuf>> {
    if std::env::var_os(TMPFS_DIR_ENV).is_none() {
        return Ok(None);
    }
    let (control, directory, marker, claim) = open_claimed_control()?;
    claim.check_current_scope()?;
    if !matches!(
        FileLock::try_exclusive(marker),
        Err(TryLockError::WouldBlock)
    ) {
        return Err(io::Error::other("the temporary claim has no live owner"));
    }
    if std::env::var_os("TMPDIR").as_deref() != Some(control.join(DATA).as_os_str()) {
        return Err(io::Error::other("TMPDIR is outside the temporary claim"));
    }
    check_private(&directory)?;
    for name in [DATA, LOGS] {
        check_private(&tree::subdir(&directory, OsStr::new(name))?)?;
    }
    Ok(Some(control.join(LOGS)))
}

pub(super) fn open_claimed_control() -> io::Result<(PathBuf, OwnedFd, File, Claim)> {
    let control = std::env::var_os(TEMP_CONTROL_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("the enclosing run has no RAM temporary claim"))?;
    let (base_path, base) = open_root(false)?;
    let invalid = || io::Error::other("invalid temporary control directory");
    let queue_path = control.parent().ok_or_else(invalid)?;
    let queue = queue_path
        .file_name()
        .filter(|q| {
            queue_path.parent() == Some(base_path.as_path())
                && q.as_encoded_bytes().starts_with(QUEUE_PREFIX.as_bytes())
        })
        .ok_or_else(invalid)?;
    let name = control
        .file_name()
        .filter(|n| n.as_encoded_bytes().starts_with(PREFIX.as_bytes()))
        .ok_or_else(invalid)?;
    let root = tree::subdir(&base, queue)?;
    check_private(&root)?;
    let directory = tree::subdir(&root, name)?;
    let Some((marker, claim)) = claim::read(&root, &claim::sidecar(name))? else {
        return Err(io::Error::other("the temporary directory has no claim"));
    };
    claim.owns(&directory)?;
    Ok((control, directory, marker, claim))
}
