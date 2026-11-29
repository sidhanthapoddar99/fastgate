//! Reading tickets and leases: which are alive, which are dead, and what each holds. A dead entry
//! is set aside under the admission lock; a live one that cannot be read stops admission.

use super::marks::Holds;
use super::{Admission, Store, io};
use crate::model::{FORMAT, Lease, RunId, Ticket, now_ms};
use crate::schedule::Live;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Whether an entry's lock is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    Alive,
    Dead,
    /// The file is gone.
    Gone,
}

/// Whether the file at `path` is locked by a live holder.
pub fn liveness(path: &Path) -> fast_gate_diag::Result<Liveness> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Liveness::Gone),
        Err(e) => return Err(io(path, "opened", &e)),
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(Liveness::Dead),
        Err(TryLockError::WouldBlock) => Ok(Liveness::Alive),
        Err(TryLockError::Error(e)) => Err(io(path, "locked", &e)),
    }
}

/// Everything in the queue now.
#[derive(Debug, Default)]
pub struct Scan {
    pub leases: Vec<Live>,
    pub tickets: Vec<Ticket>,
    pub holds: Holds,
    pub cancels: BTreeSet<RunId>,
    /// Entries whose holders have exited, to set aside.
    pub dead: Vec<PathBuf>,
}

impl Store {
    /// Reads every ticket, lease, hold and cancel. A live entry that cannot be read is an error,
    /// because the room it holds is unknown.
    pub fn scan(&self) -> fast_gate_diag::Result<Scan> {
        let now = now_ms();
        let mut scan = Scan::default();
        for (path, lease) in self.entries::<Lease>("leases", &mut scan.dead)? {
            let used = self
                .cgroup_of(&path)
                .and_then(|c| crate::machine::usage(&c));
            scan.leases.push(Live {
                age_ms: now.saturating_sub(lease.grant.at_ms),
                memory_now: used.as_ref().map(|u| u.memory),
                cpu_usec: used.and_then(|u| u.cpu_usec),
                cpu_threads: None,
                lease,
            });
        }
        let tickets = self.entries::<Ticket>("tickets", &mut scan.dead)?;
        scan.tickets = tickets.into_iter().map(|(_, t)| t).collect();
        scan.holds = self.holds()?;
        scan.cancels = self.cancels()?;
        Ok(scan)
    }

    /// The cgroup a lease's holder named, if it named one.
    pub(crate) fn cgroup_of(&self, lease: &Path) -> Option<PathBuf> {
        let bytes = std::fs::read(lease.with_extension("cgroup")).ok()?;
        let text = String::from_utf8(bytes).ok()?;
        Some(PathBuf::from(text))
    }

    /// The live entries in `dir`, read; dead ones go into `dead`.
    fn entries<T: DeserializeOwned + Format>(
        &self,
        dir: &str,
        dead: &mut Vec<PathBuf>,
    ) -> fast_gate_diag::Result<Vec<(PathBuf, T)>> {
        let mut out = Vec::new();
        for path in list(&self.dir(dir))? {
            let hidden = is_new(&path);
            match liveness(&path)? {
                Liveness::Gone => {}
                Liveness::Dead => dead.push(path),
                Liveness::Alive if hidden => {}
                Liveness::Alive => out.push((path.clone(), read_entry::<T>(&path)?)),
            }
        }
        Ok(out)
    }

    /// Sets the dead entries aside: a lease moves to `retired/`, anything else is removed, and
    /// retired leases older than a week go. Only under the admission lock, so no entry being
    /// written is mistaken for a dead one.
    pub fn reclaim(&self, _: &Admission, dead: &[PathBuf]) -> fast_gate_diag::Result<()> {
        let leases = self.dir("leases");
        for path in dead {
            let lease = path.parent() == Some(leases.as_path()) && is_json(path);
            if lease && let Some(name) = path.file_name() {
                let to = self.dir("retired").join(name);
                std::fs::rename(path, &to).map_err(|e| io(path, "retired", &e))?;
                let _ = File::options()
                    .write(true)
                    .open(&to)
                    .and_then(|f| f.set_modified(SystemTime::now()));
                self.stop_slice(path);
                let _ = std::fs::remove_file(path.with_extension("cgroup"));
            } else {
                remove(path)?;
            }
        }
        self.prune_retired()
    }

    /// Stops the slice a dead lease's run left, when its starter was killed before it could.
    /// Every process of the run has exited, so the slice is empty.
    fn stop_slice(&self, lease: &Path) {
        let slice = self.cgroup_of(lease).and_then(|dir| {
            let slice = crate::scope::Slice::from_dir(&dir)?;
            dir.exists().then_some(slice)
        });
        if let Some(slice) = slice {
            slice.stop();
        }
    }

    fn prune_retired(&self) -> fast_gate_diag::Result<()> {
        let week = Duration::from_secs(7 * 24 * 3600);
        for path in list(&self.dir("retired"))? {
            let old = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > week));
            if old {
                remove(&path)?;
            }
        }
        Ok(())
    }
}

/// The format a record states.
pub(crate) trait Format {
    fn format(&self) -> u32;
}

impl Format for Ticket {
    fn format(&self) -> u32 {
        self.format
    }
}

impl Format for Lease {
    fn format(&self) -> u32 {
        self.ticket.format
    }
}

/// One live record. A record in another format, or one that does not parse, is FG8003.
fn read_entry<T: DeserializeOwned + Format>(path: &Path) -> fast_gate_diag::Result<T> {
    let text = std::fs::read(path).map_err(|e| io(path, "read", &e))?;
    let unreadable = |why: String| {
        Box::new(Diagnostic::error(
            &code::UNREADABLE_ENTRY,
            format!("{} is alive but cannot be read: {why}", path.display()),
        ))
    };
    let record: T = serde_json::from_slice(&text).map_err(|e| unreadable(e.to_string()))?;
    if record.format() != FORMAT {
        return Err(unreadable(format!(
            "it is in format {}, and this fast-gate reads format {FORMAT}",
            record.format()
        )));
    }
    Ok(record)
}

/// Whether `path` is a record still being written, `.new-<run>`.
fn is_new(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.as_encoded_bytes().starts_with(b".new-"))
}

/// The JSON files in `dir`, and records still being written, sorted.
pub(crate) fn list(dir: &Path) -> fast_gate_diag::Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(dir).map_err(|e| io(dir, "listed", &e))?;
    let mut out = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| io(dir, "listed", &e))?.path();
        if is_json(&path) || is_new(&path) {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

fn is_json(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "json")
}

pub(crate) fn remove(path: &Path) -> fast_gate_diag::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(path, "removed", &e)),
    }
}
