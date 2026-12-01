//! A completed write audit permits this exact prepare plan on this checkout.

use super::{Candidate, Failure, fault, output_fault};
use crate::commands::run::machine::Work;
use fast_gate_home::{Area, Home, flock::FileLock};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, FileType, FlockOperation, Mode, OFlags, ResolveFlags};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

const CERTIFICATE: &[u8] = b"prepare mount and Landlock boundary verified v5\n";

pub(in super::super) struct Verified {
    _lock: FileLock,
}

pub(in super::super) fn verified(
    home: &Home,
    work: &Work<'_>,
    candidate: &Candidate<'_>,
) -> Option<Verified> {
    let key = key(work, candidate)?;
    let dir = home.path(Area::Cache).join(work.project.folder_name());
    let (fd, lock) = lock(&dir, &key, FlockOperation::NonBlockingLockShared).ok()?;
    let found = fast_gate_home::regular::read(&address(&fd, &key), CERTIFICATE.len()).ok()?;
    (found.as_deref() == Some(CERTIFICATE)).then_some(Verified { _lock: lock })
}

pub(in super::super) struct Audit {
    directory: OwnedFd,
    key: PathBuf,
    _lock: FileLock,
}

impl Audit {
    pub(in super::super) fn begin(
        home: &Home,
        work: &Work<'_>,
        candidate: &Candidate<'_>,
    ) -> Result<Self, Failure> {
        let key = key(work, candidate)
            .ok_or_else(|| fault("the producer plan cannot be bound to a prepare audit"))?;
        let (directory, _) = home.project_dir(Area::Cache, work.project)?;
        let (dir, lock) = lock(&directory, &key, FlockOperation::NonBlockingLockExclusive)
            .map_err(|why| {
                fault(format!(
                    "the prepare audit could not claim its proof: {why}"
                ))
            })?;
        match fs::unlinkat(&dir, &key, AtFlags::empty()) {
            Ok(()) => fs::fsync(&dir).map_err(output_fault)?,
            Err(rustix::io::Errno::NOENT) => {}
            Err(why) => return Err(output_fault(why)),
        }
        Ok(Self {
            directory: dir,
            key,
            _lock: lock,
        })
    }

    pub(in super::super) fn save(self) -> Result<(), Failure> {
        let _written =
            fast_gate_home::atomic::write(&address(&self.directory, &self.key), CERTIFICATE)?;
        Ok(())
    }
}

fn address(dir: &OwnedFd, key: &Path) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(key)
}

fn lock(dir: &Path, key: &Path, operation: FlockOperation) -> std::io::Result<(OwnedFd, FileLock)> {
    let dir = fs::openat2(
        fs::CWD,
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    let lock = fs::openat(
        &dir,
        key.with_extension("lock"),
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    let info = fs::fstat(&lock)?;
    if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile
        || info.st_mode & 0o077 != 0
        || info.st_nlink != 1
        || info.st_uid != rustix::process::geteuid().as_raw()
    {
        return Err(std::io::Error::other(
            "the prepare proof lock is not a private file",
        ));
    }
    fs::flock(&lock, operation)?;
    Ok((dir, FileLock::from_locked(lock.into())))
}

pub(in super::super) fn key(work: &Work<'_>, candidate: &Candidate<'_>) -> Option<PathBuf> {
    let plan = super::plan_digest(work, candidate.target, &candidate.plan.steps)?;
    let checkout = super::super::digest(work, &work.loaded.root)?;
    Some(PathBuf::from(format!("prepare-writes-{checkout}-{plan}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_revocation_and_proof_use_are_exclusive() {
        use FlockOperation::{NonBlockingLockExclusive as Write, NonBlockingLockShared as Read};

        let folder = tempfile::tempdir().unwrap();
        let key = Path::new("prepare-proof");
        let (_, reader) = lock(folder.path(), key, Read).unwrap();
        assert!(lock(folder.path(), key, Read).is_ok());
        assert!(lock(folder.path(), key, Write).is_err());
        drop(reader);
        let (_, writer) = lock(folder.path(), key, Write).unwrap();
        assert!(lock(folder.path(), key, Read).is_err());
        assert!(lock(folder.path(), key, Write).is_err());
        drop(writer);
        assert!(lock(folder.path(), key, Read).is_ok());
    }

    #[test]
    fn dropping_a_proof_lock_unlocks_a_still_open_copy() {
        use FlockOperation::{NonBlockingLockExclusive as Write, NonBlockingLockShared as Read};
        use rustix::fd::AsFd;

        let folder = tempfile::tempdir().unwrap();
        let key = Path::new("prepare-proof");
        for operation in [Read, Write] {
            let (_, holder) = lock(folder.path(), key, operation).unwrap();
            let inherited = holder.as_fd().try_clone_to_owned().unwrap();
            assert!(lock(folder.path(), key, Write).is_err());
            drop(holder);
            let (_, _next) = lock(folder.path(), key, Write)
                .expect("the dropped proof holder released the lock");
            fs::fstat(&inherited).expect("the inherited descriptor is still open");
        }
    }
}
