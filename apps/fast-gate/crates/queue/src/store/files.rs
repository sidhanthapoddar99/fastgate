//! Writing a ticket and a lease. Each is written to a hidden name, locked, then renamed into place,
//! so no reader ever sees a file that is half written or not yet locked.

use super::{Admission, Store, io};
use crate::model::{Lease, RunId, Ticket};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

/// A waiting run's ticket, locked while this value lives. Dropping it removes the ticket.
#[derive(Debug)]
pub struct TicketFile {
    path: PathBuf,
    _file: File,
}

impl TicketFile {
    /// Marks the ticket as checked now, so other waiters know this one still polls.
    pub fn touch(&self) {
        let _ = self._file.set_modified(std::time::SystemTime::now());
    }
}

impl Drop for TicketFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A running run's lease, locked while this value lives. Its descriptor is closed to new programs;
/// the run's command gets its own copy at launch, so the lock also lasts while the command's tree
/// keeps it, and no other child of the holder ever holds it.
#[derive(Debug)]
pub struct LeaseFile {
    path: PathBuf,
    file: File,
}

impl LeaseFile {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A copy of the descriptor that a program started next inherits. Drop it once that program
    /// has started.
    pub(crate) fn inheritable(&self) -> fast_gate_diag::Result<rustix::fd::OwnedFd> {
        rustix::io::dup(&self.file).map_err(|e| io(&self.path, "copied", &e.into()))
    }
}

impl Store {
    /// Writes `ticket` and locks it, under the admission lock.
    pub fn write_ticket(
        &self,
        _: &Admission,
        ticket: &Ticket,
    ) -> fast_gate_diag::Result<TicketFile> {
        let (path, file) = self.place("tickets", &ticket.run, ticket)?;
        Ok(TicketFile { path, _file: file })
    }

    /// Writes `lease` and its launch record, and locks the lease, under the admission lock.
    pub fn write_lease(&self, a: &Admission, lease: &Lease) -> fast_gate_diag::Result<LeaseFile> {
        self.write_launch(a, lease.run(), &super::LaunchRecord::admitted())?;
        let placed = self.place("leases", lease.run(), lease);
        if placed.is_err() {
            let _ = std::fs::remove_file(self.launch_path(lease.run()));
        }
        let (path, file) = placed?;
        Ok(LeaseFile { path, file })
    }

    /// Writes `value` as `<dir>/<run>.json`, locked before it appears under that name.
    fn place(
        &self,
        dir: &str,
        run: &RunId,
        value: &impl serde::Serialize,
    ) -> fast_gate_diag::Result<(PathBuf, File)> {
        let dir = self.dir(dir);
        let tmp = dir.join(format!(".new-{run}"));
        let path = dir.join(format!("{run}.json"));
        let text = serde_json::to_vec(value).map_err(|e| io(&path, "written", &e.into()))?;
        let mut file = File::options()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .map_err(|e| io(&tmp, "created", &e))?;
        file.lock().map_err(|e| io(&tmp, "locked", &e))?;
        file.write_all(&text).map_err(|e| io(&tmp, "written", &e))?;
        if path.exists() {
            let _ = std::fs::remove_file(&tmp);
            return Err(io(
                &path,
                "created",
                &std::io::ErrorKind::AlreadyExists.into(),
            ));
        }
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "created", &e))?;
        Ok((path, file))
    }
}
