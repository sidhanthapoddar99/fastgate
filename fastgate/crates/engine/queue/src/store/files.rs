//! Writing a ticket and a lease. Each is written to a hidden name, locked, then renamed into place,
//! so no reader ever sees a file that is half written or not yet locked.

use super::{Admission, Store, io};
use fastgate_base::RunId;
use fastgate_base::fs::dir::Dir;
use fastgate_base::fs::file::{FileId, id_from_file};
use fastgate_base::fs::record_lock::RecordLock;
use fastgate_schedule::model::{Lease, Ticket};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// A waiting run's ticket, locked while this value lives. Dropping it removes the ticket.
#[derive(Debug)]
pub struct TicketFile {
    path: PathBuf,
    file: RecordLock,
    dir: Dir,
    identity: FileId,
    monotonic: bool,
}

impl TicketFile {
    /// Marks the ticket as checked now, so other waiters know this one still polls.
    pub(crate) fn touch(&self) -> fastgate_diag::Result<()> {
        use std::time::{Duration, SystemTime};
        let time = if self.monotonic {
            SystemTime::UNIX_EPOCH + Duration::from_millis(crate::clock::boot_ms())
        } else {
            SystemTime::now()
        };
        self.file
            .file()
            .set_modified(time)
            .map_err(|e| io(&self.path, "touched", &e))
    }

    pub(crate) fn remove(&self) {
        if let Some(name) = self.path.file_name().and_then(|name| name.to_str())
            && self.dir.entry_id(name).is_ok_and(|id| id == self.identity)
        {
            let _ = self.dir.remove(name);
        }
    }
}

impl Drop for TicketFile {
    fn drop(&mut self) {
        self.remove();
    }
}

/// A running run's lease. Its lock descriptor closes on exec, except in the client that asks
/// systemd for the run's slice ([`Self::share`]). After the starter releases it,
/// the run's slice or group keeps the lease while anything of the run is left.
#[derive(Debug)]
pub struct LeaseFile {
    pub(super) path: PathBuf,
    pub(super) file: RecordLock,
}

impl LeaseFile {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The locked file, for a child that must hold the lease too. If this process is killed, the
    /// lease stays locked until the child ends.
    pub(crate) fn share(&self) -> std::io::Result<std::fs::File> {
        self.file.file().try_clone()
    }

    pub(crate) fn release(self) -> std::io::Result<()> {
        self.file.unlock().map(drop)
    }
}

impl Store {
    /// Writes `ticket` and locks it, under the admission lock.
    pub fn write_ticket(
        &self,
        _: &Admission,
        ticket: &Ticket,
    ) -> fastgate_diag::Result<TicketFile> {
        let dir = self.entry_dir("tickets")?;
        let (path, file) = self.place("tickets", &dir, &ticket.run, ticket)?;
        let identity = id_from_file(file.file()).map_err(|e| io(&path, "read", &e))?;
        let held = TicketFile {
            path,
            file,
            dir,
            identity,
            monotonic: ticket.registered_tick.is_some(),
        };
        held.touch()?;
        Ok(held)
    }

    /// Writes `lease` and its launch record, and locks the lease, under the admission lock.
    pub fn write_lease(&self, a: &Admission, lease: &Lease) -> fastgate_diag::Result<LeaseFile> {
        let launch = super::LaunchRecord::for_ticket(&lease.ticket);
        self.write_lease_with_launch(a, lease, &launch)
    }

    pub(crate) fn write_lease_with_launch(
        &self,
        a: &Admission,
        lease: &Lease,
        launch: &super::LaunchRecord,
    ) -> fastgate_diag::Result<LeaseFile> {
        let dir = self.entry_dir("leases")?;
        self.write_launch(a, lease.run(), launch)?;
        let placed = self.place("leases", &dir, lease.run(), lease);
        if placed.is_err() {
            let _ = std::fs::remove_file(self.launch_path(lease.run()));
        }
        let (path, file) = placed?;
        Ok(LeaseFile { path, file })
    }

    pub(super) fn entry_dir(&self, name: &str) -> fastgate_diag::Result<Dir> {
        let path = self.dir(name);
        let dir = Dir::open(&path).map_err(|e| io(&path, "opened", &e))?;
        let id = dir.id().map_err(|e| io(&path, "read", &e))?;
        if Some(id) != self.pinned(name) {
            return Err(io(&path, "opened", &ErrorKind::NotFound.into()));
        }
        Ok(dir)
    }

    /// Writes `value` as `<dir>/<run>.json`, locked before it appears under that name.
    fn place(
        &self,
        name: &str,
        dir: &Dir,
        run: &RunId,
        value: &impl serde::Serialize,
    ) -> fastgate_diag::Result<(PathBuf, RecordLock)> {
        let folder = self.dir(name);
        let tmp_name = format!(".new-{run}");
        let entry = format!("{run}.json");
        let tmp = folder.join(&tmp_name);
        let path = folder.join(&entry);
        let text = crate::records::encode(&path, value, "written")?;
        if text.len() > fastgate_base::bounded_io::MAX_BYTES {
            return Err(io(
                &path,
                "created",
                &std::io::Error::other("the queue record is over 1 MiB"),
            ));
        }
        let file = dir
            .create_new(&tmp_name)
            .map_err(|e| io(&tmp, "created", &e))?;
        let result = (|| -> fastgate_diag::Result<RecordLock> {
            let lock = RecordLock::exclusive(file, &tmp).map_err(|e| io(&tmp, "locked", &e))?;
            lock.file()
                .write_all(&text)
                .map_err(|e| io(&tmp, "written", &e))?;
            dir.rename_new(&tmp_name, &entry)
                .map_err(|e| io(&path, "created", &e))?;
            Ok(lock)
        })();
        if result.is_err() {
            let _ = dir.remove(&tmp_name);
        }
        Ok((path, result?))
    }
}

// Windows refuses to rename a folder while a file in it is open, so a runtime is never replaced
// under a held ticket there.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_ticket_from_an_old_runtime_leaves_its_successor() {
        let d = tempfile::tempdir().expect("temp");
        let runtime = d.path().join("runtime");
        let store = Store::at(&runtime).expect("first ledger");
        let a = store.admission().expect("first admission");
        let ticket: Ticket = serde_json::from_value(serde_json::json!({
            "format": fastgate_schedule::model::FORMAT, "run": "who", "seq": 1,
            "who": {
                "project": "fixture", "worktree": "/checkout", "target": "test",
                "class": "suite", "priority": "normal", "pid": 1, "pid_start": 1
            },
            "ask": { "threads_min": 1, "threads_max": 1, "memory": 0 },
            "asked_at_ms": 1
        }))
        .expect("fixture ticket");
        let first = store.write_ticket(&a, &ticket).expect("old ticket");
        drop(a);
        std::fs::rename(&runtime, d.path().join("old")).expect("old runtime lost");

        let successor = Store::at(&runtime).expect("new ledger");
        let a = successor.admission().expect("new admission");
        let _new = successor.write_ticket(&a, &ticket).expect("new ticket");
        drop(first);

        assert!(successor.ticket_path(&ticket.run).is_file());
        assert!(
            !d.path()
                .join("old")
                .join(super::super::GENERATION)
                .join("tickets")
                .join(format!("{}.json", ticket.run))
                .exists()
        );
    }
}
