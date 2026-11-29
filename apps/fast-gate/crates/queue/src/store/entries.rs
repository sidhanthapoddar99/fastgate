//! Reading tickets and leases: which are alive, which are dead, and what each holds.
//!
//! A ticket is alive while its waiter holds its lock. A lease is alive while any process holds its
//! lock or its run's slice holds a process: the kernel keeps a slice populated for the whole
//! process tree, whatever descriptors its programs close, and the lock covers a run with no slice.
//! A lease is set aside only when both are gone.

use super::marks::Holds;
use super::open::{Opened, locked, open, read};
use super::{Store, io};
use crate::model::{FORMAT, Lease, RunId, Ticket, now_ms};
use crate::schedule::Live;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A waiting run touches its ticket at every check. One untouched this long is stopped or stuck:
/// it keeps its place, but the plan keeps no room for it until it checks again.
pub const STALL_MS: u64 = 5_000;

/// Whether an entry is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    Alive,
    Dead,
    /// The file is gone.
    Gone,
}

/// Whether the file at `path` is locked by a live holder.
pub fn liveness(path: &Path) -> fast_gate_diag::Result<Liveness> {
    Ok(match open(path)? {
        None => Liveness::Gone,
        Some(o) if locked(&o, path)? => Liveness::Alive,
        Some(_) => Liveness::Dead,
    })
}

/// A live entry that cannot be read. The room it holds is unknown, so nothing is admitted while
/// a lease is damaged; a damaged ticket holds no room and is only listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Damaged {
    /// The entry's file name without `.json`.
    pub run: String,
    pub lease: bool,
    pub why: String,
}

/// Everything in the queue now.
#[derive(Debug, Default)]
pub struct Scan {
    pub leases: Vec<Live>,
    /// Waiting runs that checked the queue within [`STALL_MS`].
    pub tickets: Vec<Ticket>,
    /// Waiting runs that did not.
    pub stalled: Vec<Ticket>,
    pub damaged: Vec<Damaged>,
    pub holds: Holds,
    pub cancels: BTreeSet<RunId>,
    /// Entries whose holders have exited, to set aside.
    pub dead: Vec<PathBuf>,
}

impl Store {
    /// Whether the lease at `path` is alive: its lock is held, or its run's slice holds a process.
    pub fn lease_liveness(&self, path: &Path) -> fast_gate_diag::Result<Liveness> {
        let flock = liveness(path)?;
        if flock == Liveness::Dead && self.launch_of(path).is_some_and(|r| r.populated()) {
            return Ok(Liveness::Alive);
        }
        Ok(flock)
    }

    /// The lease at `path`, read through one descriptor, or `None` when it is gone.
    pub(crate) fn read_lease(&self, path: &Path) -> fast_gate_diag::Result<Option<Lease>> {
        match open(path)? {
            Some(opened) => read_entry(&opened, path).map(Some),
            None => Ok(None),
        }
    }

    /// Reads every ticket, lease, hold and cancel.
    pub fn scan(&self) -> fast_gate_diag::Result<Scan> {
        let now = now_ms();
        let mut scan = Scan::default();
        for (path, lease, _) in self.entries::<Lease>("leases", &mut scan)? {
            let used = self
                .launch_of(&path)
                .and_then(|r| r.slice_dir)
                .and_then(|dir| crate::machine::usage(&dir));
            scan.leases.push(Live {
                age_ms: now.saturating_sub(lease.grant.at_ms),
                memory_now: used.as_ref().map(|u| u.memory),
                cpu_usec: used.and_then(|u| u.cpu_usec),
                cpu_threads: None,
                lease,
            });
        }
        for (_, ticket, touched) in self.entries::<Ticket>("tickets", &mut scan)? {
            let age = SystemTime::now()
                .duration_since(touched)
                .map_or(0, |d| d.as_millis() as u64);
            if age > STALL_MS {
                scan.stalled.push(ticket);
            } else {
                scan.tickets.push(ticket);
            }
        }
        scan.holds = self.holds()?;
        scan.cancels = self.cancels()?;
        Ok(scan)
    }

    /// The live entries in `dir`, read, with when each was last touched. Dead ones go into
    /// `scan.dead`, and live ones that cannot be read into `scan.damaged`.
    fn entries<T: DeserializeOwned + Format>(
        &self,
        dir: &str,
        scan: &mut Scan,
    ) -> fast_gate_diag::Result<Vec<(PathBuf, T, SystemTime)>> {
        let leases = dir == "leases";
        let mut out = Vec::new();
        for path in list(&self.dir(dir))? {
            let Some(opened) = open(&path)? else {
                continue;
            };
            let alive = locked(&opened, &path)?
                || (leases && self.launch_of(&path).is_some_and(|r| r.populated()));
            if !alive {
                scan.dead.push(path);
            } else if !is_new(&path) {
                match read_entry::<T>(&opened, &path) {
                    Ok(record) => out.push((path, record, opened.modified)),
                    Err(d) => scan.damaged.push(damaged(&path, leases, &d)),
                }
            }
        }
        Ok(out)
    }
}

fn damaged(path: &Path, lease: bool, d: &Diagnostic) -> Damaged {
    let run = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Damaged {
        run,
        lease,
        why: d.cause.clone(),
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

/// One live record, read through the descriptor its liveness was probed on. A record in another
/// format, or one that does not parse, is FG8003.
pub(crate) fn read_entry<T: DeserializeOwned + Format>(
    opened: &Opened,
    path: &Path,
) -> fast_gate_diag::Result<T> {
    let text = read(opened, path)?;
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
pub(crate) fn is_new(path: &Path) -> bool {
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

pub(crate) fn is_json(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "json")
}

pub(crate) fn remove(path: &Path) -> fast_gate_diag::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(path, "removed", &e)),
    }
}
