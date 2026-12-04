//! Writing a ticket and a lease. Each is written to a hidden name, locked, then renamed into place,
//! so no reader ever sees a file that is half written or not yet locked.

use super::{Admission, Store, io};
use crate::model::{Lease, RunId, Ticket};
use fastgate_store::flock::FileLock;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, openat, renameat_with, statat, unlinkat};
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// A waiting run's ticket, locked while this value lives. Dropping it removes the ticket.
#[derive(Debug)]
pub struct TicketFile {
    path: PathBuf,
    file: FileLock,
    dir: File,
    identity: (u64, u64),
    monotonic: bool,
}

impl TicketFile {
    /// Marks the ticket as checked now, so other waiters know this one still polls.
    pub(crate) fn touch(&self) -> fastgate_diag::Result<()> {
        use std::time::{Duration, SystemTime};
        let time = if self.monotonic {
            SystemTime::UNIX_EPOCH + Duration::from_millis(crate::model::boot_ms())
        } else {
            SystemTime::now()
        };
        self.file
            .file()
            .set_modified(time)
            .map_err(|e| io(&self.path, "touched", &e))
    }

    pub(crate) fn sync(&self, deadline: std::time::Instant) -> fastgate_diag::Result<()> {
        super::staged::sync(&self.dir, &self.path, deadline)
    }

    pub(crate) fn remove(&self) {
        if let Some(name) = self.path.file_name()
            && statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|stat| (stat.st_dev, stat.st_ino) == self.identity)
        {
            let _ = unlinkat(&self.dir, name, AtFlags::empty());
        }
    }
}

impl Drop for TicketFile {
    fn drop(&mut self) {
        self.remove();
    }
}

/// A running run's lease. Its lock descriptor closes on exec. After the starter releases it,
/// the run's slice or group keeps the lease while anything of the run is left.
#[derive(Debug)]
pub struct LeaseFile {
    pub(super) path: PathBuf,
    pub(super) file: FileLock,
}

impl LeaseFile {
    pub fn path(&self) -> &Path {
        &self.path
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
        let info = file.file().metadata().map_err(|e| io(&path, "read", &e))?;
        let held = TicketFile {
            path,
            file,
            dir,
            identity: (info.dev(), info.ino()),
            monotonic: ticket.registered_tick.is_some(),
        };
        held.touch()?;
        Ok(held)
    }

    pub(crate) fn stage_ticket(
        &self,
        ticket: &Ticket,
        deadline: std::time::Instant,
    ) -> fastgate_diag::Result<super::staged::Prepared> {
        let path = self.ticket_path(&ticket.run);
        let bytes = super::records::encode(&path, ticket)?;
        super::staged::Prepared::new(path, bytes, deadline, true)
    }

    pub(crate) fn commit_ticket(
        &self,
        _: &Admission,
        ticket: &Ticket,
        prepared: super::staged::Prepared,
    ) -> fastgate_diag::Result<TicketFile> {
        let path = self.ticket_path(&ticket.run);
        prepared.check_parent(self.pinned("tickets"))?;
        let installed = prepared.install(false)?;
        let dir = installed.parent;
        let file = installed.lock.expect("a staged ticket is locked");
        let info = file.file().metadata().map_err(|e| io(&path, "read", &e))?;
        let ticket = TicketFile {
            path,
            file,
            dir,
            identity: (info.dev(), info.ino()),
            monotonic: ticket.registered_tick.is_some(),
        };
        ticket.touch()?;
        Ok(ticket)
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

    pub(super) fn entry_dir(&self, name: &str) -> fastgate_diag::Result<File> {
        let path = self.dir(name);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let dir = File::from(
            rustix::fs::open(&path, flags, Mode::empty())
                .map_err(|e| io(&path, "opened", &e.into()))?,
        );
        let info = dir.metadata().map_err(|e| io(&path, "read", &e))?;
        if Some((info.dev(), info.ino())) != self.pinned(name) {
            return Err(io(&path, "opened", &ErrorKind::NotFound.into()));
        }
        Ok(dir)
    }

    /// Writes `value` as `<dir>/<run>.json`, locked before it appears under that name.
    fn place(
        &self,
        name: &str,
        dir: &File,
        run: &RunId,
        value: &impl serde::Serialize,
    ) -> fastgate_diag::Result<(PathBuf, FileLock)> {
        let folder = self.dir(name);
        let tmp_name = format!(".new-{run}");
        let entry = format!("{run}.json");
        let tmp = folder.join(&tmp_name);
        let path = folder.join(&entry);
        let text = serde_json::to_vec(value).map_err(|e| io(&path, "written", &e.into()))?;
        if text.len() > crate::bounded_io::MAX_BYTES {
            return Err(io(
                &path,
                "created",
                &std::io::Error::other("the queue record is over 1 MiB"),
            ));
        }
        let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR;
        let fd = openat(dir, tmp_name.as_str(), flags, mode)
            .map_err(|e| io(&tmp, "created", &e.into()))?;
        let result = (|| -> fastgate_diag::Result<FileLock> {
            let lock = FileLock::exclusive(File::from(fd)).map_err(|e| io(&tmp, "locked", &e))?;
            lock.file()
                .write_all(&text)
                .map_err(|e| io(&tmp, "written", &e))?;
            renameat_with(
                dir,
                tmp_name.as_str(),
                dir,
                entry.as_str(),
                RenameFlags::NOREPLACE,
            )
            .map_err(|e| io(&path, "created", &e.into()))?;
            Ok(lock)
        })();
        if result.is_err() {
            let _ = unlinkat(dir, tmp_name.as_str(), AtFlags::empty());
        }
        Ok((path, result?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_ticket_from_an_old_runtime_leaves_its_successor() {
        let d = tempfile::tempdir().expect("temp");
        let runtime = d.path().join("runtime");
        let store = Store::at(&runtime).expect("first ledger");
        let a = store.admission().expect("first admission");
        let ticket: Ticket = serde_json::from_value(serde_json::json!({
            "format": crate::model::FORMAT, "run": "who", "seq": 1,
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
