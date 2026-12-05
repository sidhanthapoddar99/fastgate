//! Prove which private temporary directories belong to the enclosing launch.

use super::*;
use fastgate_store::flock::FileLock;
use std::{
    fs::{Metadata, TryLockError},
    os::unix::fs::MetadataExt,
};

pub struct TempDirectories {
    paths: [PathBuf; 2],
    metadata: [Metadata; 2],
}

impl TempDirectories {
    /// Temporary logs count toward the enclosing grant's runner scratch limit.
    pub fn staging_logs() -> io::Result<Option<PathBuf>> {
        if std::env::var_os(TMPFS_DIR_ENV).is_none() {
            return Ok(None);
        }
        let temp = Self::current()?;
        let path = temp.paths[0].join(LOGS);
        check_private(&tree::subdir(
            &tree::open_dir(&temp.paths[0])?,
            OsStr::new(LOGS),
        )?)?;
        Ok(Some(path))
    }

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

/// A single recorded producer can use the empty TMPDIR made by its own live queue lease.
pub struct FreshTemp {
    path: PathBuf,
    directory: OwnedFd,
}

impl FreshTemp {
    /// Verify the inherited claim against the worker's authenticated enclosing grant and
    /// the exact TMPDIR the producer will receive. Claim this use once per lease.
    pub fn claim(lease_slice: &Path, effective: &OsStr) -> io::Result<Self> {
        let (control, directory, marker, claim) = open_claimed_control()?;
        claim.check_current_scope()?;
        if !matches!(&claim.owner, Owner::Slice(owner) if owner == lease_slice)
            || !matches!(
                FileLock::try_exclusive(marker),
                Err(TryLockError::WouldBlock)
            )
        {
            return Err(io::Error::other(
                "TMPDIR belongs to a different or retired lease",
            ));
        }
        fresh(&control, &directory, &claim, effective)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Recheck the launch precondition before the held producer can execute workload code.
    pub fn check_empty(&self) -> io::Result<()> {
        let current = tree::open_dir(&self.path)?;
        let before = fs::fstat(&self.directory)?;
        let now = fs::fstat(&current)?;
        if (before.st_dev, before.st_ino) != (now.st_dev, now.st_ino)
            || self.path.canonicalize()? != self.path
        {
            return Err(rustix::io::Errno::STALE.into());
        }
        for entry in Dir::read_from(&current)? {
            if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
                return Err(io::Error::other("the lease TMPDIR is not empty"));
            }
        }
        Ok(())
    }
}

pub(super) fn fresh(
    control: &Path,
    directory: &OwnedFd,
    claim: &Claim,
    effective: &OsStr,
) -> io::Result<FreshTemp> {
    let path = control.join(DATA);
    if path.as_os_str() != effective {
        return Err(io::Error::other("the launcher replaced the lease TMPDIR"));
    }
    let data = tree::subdir(directory, OsStr::new(DATA))?;
    check_private(&data)?;
    claim.owns_data(&data)?;
    let fresh = FreshTemp {
        path,
        directory: data,
    };
    fresh.check_empty()?;
    fs::mkdirat(directory, ".tree-scratch", Mode::RWXU)?;
    Ok(fresh)
}

fn private_metadata(fd: OwnedFd) -> io::Result<Metadata> {
    check_private(&fd)?;
    File::from(fd).metadata()
}

pub(super) fn open_claimed_control() -> io::Result<(PathBuf, OwnedFd, File, Claim)> {
    let control = std::env::var_os(CONTROL_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("the enclosing run has no RAM temporary claim"))?;
    let (root_path, root) = open_root(false)?;
    let name = control
        .file_name()
        .filter(|n| {
            control.parent() == Some(root_path.as_path())
                && n.as_encoded_bytes().starts_with(PREFIX.as_bytes())
        })
        .ok_or_else(|| io::Error::other("invalid temporary control directory"))?;
    let directory = tree::subdir(&root, name)?;
    let Some((marker, claim)) = claim::read(&root, &claim::sidecar(name))? else {
        return Err(io::Error::other("the temporary directory has no claim"));
    };
    claim.owns(&directory)?;
    Ok((control, directory, marker, claim))
}
