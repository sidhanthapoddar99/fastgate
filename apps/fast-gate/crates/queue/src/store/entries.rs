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
            let slice = self.launch_of(&path).and_then(|r| r.slice_dir);
            // A claim follows the slice of the run it is part of, whose use that run counts.
            let own = slice.as_deref().filter(|_| !lease.ticket.ask.claims_only());
            let used = own.and_then(crate::machine::usage);
            scan.leases.push(Live {
                age_ms: now.saturating_sub(lease.grant.at_ms),
                memory_now: used.as_ref().map(|u| u.memory),
                cpu_usec: used.and_then(|u| u.cpu_usec),
                cpu_threads: None,
                slice: own.map(Path::to_path_buf),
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
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // A folder a read-only open did not make holds nothing yet.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io(dir, "listed", &e)),
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Ask, Cap, Class, Grant, Priority, Who};
    use crate::store::LaunchRecord;

    fn lease(run: &str, threads: u32, memory: u64) -> Lease {
        Lease {
            ticket: Ticket {
                format: FORMAT,
                run: RunId::new(run).expect("id"),
                who: Who {
                    project: "p".into(),
                    worktree: PathBuf::from("/w"),
                    target: "t".into(),
                    class: Class::Edit,
                    priority: Priority::Normal,
                    pid: 1,
                    pid_start: 1,
                },
                ask: Ask {
                    threads_min: threads,
                    threads_max: threads,
                    memory,
                    slots: Default::default(),
                    locks: Default::default(),
                },
                cap: Cap::default(),
                bounds: Vec::new(),
                asked_at_ms: 0,
            },
            grant: Grant {
                threads,
                memory,
                at_ms: 0,
            },
            kept: None,
        }
    }

    #[test]
    fn a_claim_in_a_runs_slice_leaves_the_slices_use_to_the_run() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let slice = dir.path().join("app-fastgate_r.slice");
        std::fs::create_dir(&slice).expect("slice");
        std::fs::write(slice.join("memory.current"), "1073741824\n").expect("write");
        std::fs::write(slice.join("memory.stat"), "inactive_file 0\n").expect("write");
        let a = store.admission().expect("lock");
        let mut record = LaunchRecord::admitted();
        record.slice_dir = Some(slice.clone());
        let mut held = Vec::new();
        for l in [lease("run", 1, 1 << 30), lease("claim", 0, 0)] {
            held.push(store.write_lease(&a, &l).expect("lease"));
            store.write_launch(&a, l.run(), &record).expect("record");
        }
        let scan = store.scan().expect("scan");
        let live = |run: &str| {
            let found = scan.leases.iter().find(|l| l.lease.run().as_str() == run);
            found.expect("listed").clone()
        };
        assert_eq!(live("run").memory_now, Some(1 << 30));
        assert_eq!(live("run").slice, Some(slice));
        assert_eq!(
            live("claim").memory_now,
            None,
            "the run counts its slice once"
        );
        assert_eq!(live("claim").slice, None);
        assert_eq!(live("claim").charged(), 0);
    }
}
