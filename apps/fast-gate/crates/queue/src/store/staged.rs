//! Flush immutable record bytes before the admission transaction. Its only write is a rename.

use crate::bounded_io::{self, MonotonicDeadline};
use fast_gate_diag::Result;
use fast_gate_home::flock::FileLock;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::io as fault;

pub(crate) struct Prepared {
    temp: tempfile::NamedTempFile,
    lock: Option<FileLock>,
    parent: File,
    path: PathBuf,
    deadline: MonotonicDeadline,
}

impl Prepared {
    pub(super) fn new(
        path: PathBuf,
        bytes: Vec<u8>,
        deadline: Instant,
        lock: bool,
    ) -> Result<Self> {
        Self::new_with(
            path,
            bytes,
            deadline,
            lock,
            #[cfg(test)]
            None,
        )
    }

    pub(super) fn new_with(
        path: PathBuf,
        bytes: Vec<u8>,
        deadline: Instant,
        lock: bool,
        #[cfg(test)] stall: Option<bounded_io::stalls::Stall>,
    ) -> Result<Self> {
        if bytes.len() > bounded_io::MAX_BYTES {
            return Err(fault(
                &path,
                "staged",
                &io::Error::other("the queue record exceeds its limit"),
            ));
        }
        let deadline = bounded_io::cutoff_for(deadline)
            .map_err(|e| fault(&path, "staged durably before admission", &e))?;
        let name = path.clone();
        #[cfg(test)]
        let stall =
            stall.or_else(|| bounded_io::stalls::take(bounded_io::stalls::Point::StageFlush));
        bounded_io::write_before(deadline, move || {
            let folder = name
                .parent()
                .ok_or_else(|| io::Error::other("the record has no parent"))?;
            let parent = File::from(fs::openat2(
                fs::CWD,
                folder,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
            )?);
            let mut temp = tempfile::Builder::new()
                .prefix(&fast_gate_home::atomic::temp_prefix())
                .tempfile_in(format!("/proc/self/fd/{}", parent.as_raw_fd()))?;
            let lock = lock
                .then(|| FileLock::exclusive(temp.as_file().try_clone()?))
                .transpose()?;
            temp.write_all(&bytes)?;
            #[cfg(test)]
            bounded_io::stalls::hold(stall);
            temp.as_file().sync_all()?;
            Ok(Self {
                temp,
                lock,
                parent,
                path: name,
                deadline,
            })
        })
        .map_err(|e| fault(&path, "staged durably before admission", &e))
    }

    pub(super) fn check_parent(&self, expected: Option<(u64, u64)>) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let meta = self
            .parent
            .metadata()
            .map_err(|e| fault(&self.path, "identified", &e))?;
        if expected != Some((meta.dev(), meta.ino())) {
            return Err(fault(
                &self.path,
                "committed",
                &io::Error::other("the queue directory changed"),
            ));
        }
        Ok(())
    }

    /// Commit under the verified admission transaction. The caller rechecks its previous record
    /// or proves this is a new name. No durability waits run in this method.
    pub(super) fn install(self, replace: bool) -> Result<Installed> {
        let Self {
            temp,
            lock,
            parent,
            path,
            deadline,
        } = self;
        if deadline.expired() {
            return Err(fault(&path, "committed", &io::ErrorKind::TimedOut.into()));
        }
        let file_name = path.file_name().expect("a staged record has a name");
        let name = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(file_name);
        let result = if replace {
            temp.persist(name)
        } else {
            temp.persist_noclobber(name)
        };
        result.map_err(|e| fault(&path, "committed", &e.error))?;
        Ok(Installed {
            lock,
            parent,
            path,
            deadline,
        })
    }
}

pub(crate) struct Installed {
    pub(super) lock: Option<FileLock>,
    pub(super) parent: File,
    path: PathBuf,
    deadline: MonotonicDeadline,
}

impl Installed {
    pub(crate) fn sync(&self) -> Result<()> {
        sync_before(&self.parent, &self.path, self.deadline)
    }
}

pub(super) fn sync(dir: &File, path: &Path, deadline: Instant) -> Result<()> {
    let deadline =
        bounded_io::cutoff_for(deadline).map_err(|e| fault(path, "synced after admission", &e))?;
    sync_before(dir, path, deadline)
}

fn sync_before(dir: &File, path: &Path, deadline: MonotonicDeadline) -> Result<()> {
    let dir = dir
        .try_clone()
        .map_err(|e| fault(path, "pinned for flush", &e))?;
    #[cfg(test)]
    let stall = if path.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("leases"))
        && path.extension() == Some(std::ffi::OsStr::new("json"))
    {
        bounded_io::stalls::take(bounded_io::stalls::Point::GrantDirFlush)
    } else {
        None
    };
    bounded_io::write_before(deadline, move || {
        #[cfg(test)]
        bounded_io::stalls::hold(stall);
        dir.sync_all()
    })
    .map_err(|e| fault(path, "synced after admission", &e))
}

pub(crate) fn deadline() -> Instant {
    bounded_io::call_deadline().unwrap_or_else(|| Instant::now() + Duration::from_secs(3))
}
