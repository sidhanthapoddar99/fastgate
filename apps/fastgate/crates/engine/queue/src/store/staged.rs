//! Flush immutable record bytes before the admission transaction. Its only write is a rename.

use fastgate_base::bounded_io;

use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::fs::dir::Dir;
use fastgate_base::fs::file::{FileId, id_from_file};
use fastgate_diag::Result;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::io as fault;

pub(crate) struct Prepared {
    temp: tempfile::NamedTempFile,
    parent: Dir,
    path: PathBuf,
    deadline: MonotonicDeadline,
}

impl Prepared {
    pub(super) fn new(path: PathBuf, bytes: Vec<u8>, deadline: Instant) -> Result<Self> {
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
        let stall = crate::stalls::take(crate::stalls::Point::StageFlush);
        bounded_io::write_before(deadline, move || {
            let folder = name
                .parent()
                .ok_or_else(|| io::Error::other("the record has no parent"))?;
            let parent = Dir::open_unlinked(folder)?;
            let mut temp = tempfile::Builder::new()
                .prefix(&fastgate_base::fs::atomic::temp_prefix())
                .tempfile_in(parent.here()?)?;
            temp.write_all(&bytes)?;
            #[cfg(test)]
            crate::stalls::hold(stall);
            temp.as_file().sync_all()?;
            Ok(Self {
                temp,
                parent,
                path: name,
                deadline,
            })
        })
        .map_err(|e| fault(&path, "staged durably before admission", &e))
    }

    pub(super) fn check_parent(&self, expected: Option<FileId>) -> Result<()> {
        let id =
            id_from_file(self.parent.file()).map_err(|e| fault(&self.path, "identified", &e))?;
        if expected != Some(id) {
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
    pub(super) fn install(self) -> Result<Installed> {
        let Self {
            temp,
            parent,
            path,
            deadline,
        } = self;
        if deadline.expired() {
            return Err(fault(&path, "committed", &io::ErrorKind::TimedOut.into()));
        }
        let file_name = path.file_name().expect("a staged record has a name");
        let name = parent
            .here()
            .map_err(|e| fault(&path, "committed", &e))?
            .join(file_name);
        temp.persist(name)
            .map_err(|e| fault(&path, "committed", &e.error))?;
        Ok(Installed {
            parent,
            path,
            deadline,
        })
    }
}

pub(crate) struct Installed {
    parent: Dir,
    path: PathBuf,
    deadline: MonotonicDeadline,
}

impl Installed {
    pub(crate) fn sync(&self) -> Result<()> {
        sync_before(&self.parent, &self.path, self.deadline)
    }
}

fn sync_before(dir: &Dir, path: &Path, deadline: MonotonicDeadline) -> Result<()> {
    let dir = dir
        .file()
        .try_clone()
        .map_err(|e| fault(path, "pinned for flush", &e))?;
    #[cfg(test)]
    let stall = if path.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("leases"))
        && path.extension() == Some(std::ffi::OsStr::new("json"))
    {
        crate::stalls::take(crate::stalls::Point::GrantDirFlush)
    } else {
        None
    };
    bounded_io::write_before(deadline, move || {
        #[cfg(test)]
        crate::stalls::hold(stall);
        dir.sync_all()
    })
    .map_err(|e| fault(path, "synced after admission", &e))
}

pub(crate) fn deadline() -> Instant {
    bounded_io::call_deadline().unwrap_or_else(|| Instant::now() + Duration::from_secs(3))
}
