//! Prove which private temporary directories belong to the enclosing launch.

use super::*;
use fast_gate_home::flock::FileLock;
use std::{
    fs::{Metadata, TryLockError},
    os::unix::fs::MetadataExt,
};

pub struct TempDirectories {
    paths: [PathBuf; 2],
    metadata: [Metadata; 2],
}

impl TempDirectories {
    /// The CTL test runner drops its lease variables before spawning tests.
    /// Bind its temporary roots to the current kernel scope and live owner.
    pub fn current() -> io::Result<Self> {
        let (control, directory, marker, claim) = open_claimed_control()?;
        claim.check_current_scope()?;
        if !matches!(
            FileLock::try_exclusive(marker),
            Err(TryLockError::WouldBlock)
        ) {
            return Err(io::Error::other("the temporary claim has no live owner"));
        }
        let data_path = control.join(DATA);
        if std::env::var_os("TMPDIR").as_deref() != Some(data_path.as_os_str()) {
            return Err(io::Error::other("TMPDIR is outside the temporary claim"));
        }
        let data = tree::subdir(&directory, OsStr::new(DATA))?;
        Ok(Self {
            paths: [control, data_path],
            metadata: [private_metadata(directory)?, private_metadata(data)?],
        })
    }

    pub fn entries(&self) -> [(&Path, &Metadata); 2] {
        [
            (&self.paths[0], &self.metadata[0]),
            (&self.paths[1], &self.metadata[1]),
        ]
    }

    pub fn same_directories(&self, other: &Self) -> bool {
        self.paths == other.paths
            && self
                .metadata
                .iter()
                .zip(&other.metadata)
                .all(|(left, right)| (left.dev(), left.ino()) == (right.dev(), right.ino()))
    }
}

fn private_metadata(fd: OwnedFd) -> io::Result<Metadata> {
    check_private(&fd)?;
    File::from(fd).metadata()
}

pub(super) fn open_claimed_control() -> io::Result<(PathBuf, OwnedFd, File, Claim)> {
    let control = std::env::var_os(CONTROL_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("the enclosing run has no RAM temporary claim"))?;
    let root = TempRun::root()?;
    let name = control
        .file_name()
        .filter(|n| {
            control.parent() == Some(root.as_path())
                && n.as_encoded_bytes().starts_with(PREFIX.as_bytes())
        })
        .ok_or_else(|| io::Error::other("invalid temporary control directory"))?;
    let root = tree::open_dir(&root)?;
    let directory = tree::subdir(&root, name)?;
    let Some((marker, claim)) = claim::read(&root, &claim::sidecar(name))? else {
        return Err(io::Error::other("the temporary directory has no claim"));
    };
    claim.owns(&directory)?;
    Ok((control, directory, marker, claim))
}
