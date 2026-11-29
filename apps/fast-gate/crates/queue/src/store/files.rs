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
    monotonic: bool,
}

impl TicketFile {
    /// Marks the ticket as checked now, so other waiters know this one still polls.
    pub(crate) fn touch(&self) -> fast_gate_diag::Result<()> {
        use std::time::{Duration, SystemTime};
        let time = if self.monotonic {
            SystemTime::UNIX_EPOCH + Duration::from_millis(crate::model::boot_ms())
        } else {
            SystemTime::now()
        };
        self._file
            .set_modified(time)
            .map_err(|e| io(&self.path, "touched", &e))
    }
}

impl Drop for TicketFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A running run's lease, locked while this value lives. Its descriptor is closed to new programs,
/// so no child of the holder ever holds it: once the holder is gone, the run's slice or group keeps
/// the lease while anything of the run is left.
#[derive(Debug)]
pub struct LeaseFile {
    path: PathBuf,
    _file: File,
}

impl LeaseFile {
    pub fn path(&self) -> &Path {
        &self.path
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
        let held = TicketFile {
            path,
            _file: file,
            monotonic: ticket.registered_tick.is_some(),
        };
        held.touch()?;
        Ok(held)
    }

    /// Writes `lease` and its launch record, and locks the lease, under the admission lock.
    pub fn write_lease(&self, a: &Admission, lease: &Lease) -> fast_gate_diag::Result<LeaseFile> {
        let mut launch = super::LaunchRecord::admitted();
        launch.registered = Some(lease.ticket.seq);
        self.write_lease_with_launch(a, lease, &launch)
    }

    pub(crate) fn write_lease_with_launch(
        &self,
        a: &Admission,
        lease: &Lease,
        launch: &super::LaunchRecord,
    ) -> fast_gate_diag::Result<LeaseFile> {
        self.write_launch(a, lease.run(), launch)?;
        let placed = self.place("leases", lease.run(), lease);
        if placed.is_err() {
            let _ = std::fs::remove_file(self.launch_path(lease.run()));
        }
        let (path, file) = placed?;
        Ok(LeaseFile { path, _file: file })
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
        if text.len() > super::open::MAX_BYTES {
            return Err(io(
                &path,
                "created",
                &std::io::Error::other("the queue record is over 1 MiB"),
            ));
        }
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
