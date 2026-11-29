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

impl Drop for TicketFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A running run's lease. Its descriptor is inherited by every process the holder starts, so the
/// lock, and with it the lease, lasts until the whole process tree has exited. Dropping this value
/// closes only the holder's own copy.
#[derive(Debug)]
pub struct LeaseFile {
    path: PathBuf,
    file: File,
}

impl LeaseFile {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The descriptor that holds the lock, for a caller that must close it in one child, such as
    /// a server meant to outlive the run.
    pub fn file(&self) -> &File {
        &self.file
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

    /// Writes `lease` and locks it through an inheritable descriptor, under the admission lock.
    pub fn write_lease(&self, _: &Admission, lease: &Lease) -> fast_gate_diag::Result<LeaseFile> {
        let (path, file) = self.place("leases", lease.run(), lease)?;
        rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty())
            .map_err(|e| io(&path, "made inheritable", &e.into()))?;
        Ok(LeaseFile { path, file })
    }

    /// Names the cgroup that measures a lease's process tree, beside the lease, so the lease file
    /// itself is never rewritten while others read it.
    pub fn set_cgroup(&self, run: &RunId, cgroup: &Path) -> fast_gate_diag::Result<()> {
        let dir = self.dir("leases");
        let tmp = dir.join(format!(".cgroup-{run}"));
        let path = dir.join(format!("{run}.cgroup"));
        std::fs::write(&tmp, cgroup.as_os_str().as_encoded_bytes())
            .map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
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
