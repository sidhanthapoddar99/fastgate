//! A table of processes a test sets, read through the seam the way a real source is, with the
//! signals a stop sends recorded.

use super::{Proc, ProcSource, Read};
use crate::isolation::darwin::stop::{Sig, Signals};
use fastgate_base::process::{Birth, Identity};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// A process's darwin identity with birth `born`.
pub fn who(pid: u32, born: u64) -> Identity {
    Identity {
        pid,
        birth: Birth::Darwin {
            start_sec: born,
            start_usec: 0,
        },
    }
}

/// A live process with these links.
pub fn live(pid: u32, born: u64, parent: u32, group: u32, session: u32) -> Proc {
    Proc {
        identity: who(pid, born),
        parent,
        group,
        session,
    }
}

/// What the table holds for one ID.
#[derive(Debug, Clone)]
pub enum Row {
    Live(Proc, u64),
    Exited,
    Unread,
}

/// The processes a test sets, and the signals sent to them.
#[derive(Debug, Default)]
pub struct Table {
    rows: Mutex<BTreeMap<u32, Row>>,
    /// Every signal sent, in order: a group as `g<id>`, a process as `p<id>`.
    pub sent: Mutex<Vec<(String, Sig)>>,
    /// Whether the full scan fails.
    pub scan_fails: Mutex<bool>,
}

impl Table {
    /// A live process holding `footprint` bytes.
    pub fn put(&self, proc: Proc, footprint: u64) {
        let pid = proc.identity.pid;
        self.rows
            .lock()
            .unwrap()
            .insert(pid, Row::Live(proc, footprint));
    }

    pub fn exit(&self, pid: u32) {
        self.rows.lock().unwrap().insert(pid, Row::Exited);
    }

    pub fn reap(&self, pid: u32) {
        self.rows.lock().unwrap().remove(&pid);
    }

    pub fn unread(&self, pid: u32) {
        self.rows.lock().unwrap().insert(pid, Row::Unread);
    }

    pub fn signals(&self) -> Vec<(String, Sig)> {
        self.sent.lock().unwrap().clone()
    }

    fn pids(&self, keep: impl Fn(&Proc) -> bool) -> Vec<u32> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, row)| matches!(row, Row::Live(proc, _) if keep(proc)))
            .map(|(pid, _)| *pid)
            .collect()
    }
}

impl ProcSource for Table {
    fn read(&self, pid: u32) -> Read {
        match self.rows.lock().unwrap().get(&pid) {
            Some(Row::Live(proc, _)) => Read::Live(proc.clone()),
            Some(Row::Exited) => Read::Exited,
            Some(Row::Unread) => Read::Unread(format!("process {pid} cannot be read")),
            None => Read::Gone,
        }
    }

    fn children(&self, parent: u32) -> Result<Vec<u32>, String> {
        Ok(self.pids(|proc| proc.parent == parent))
    }

    fn group(&self, group: u32) -> Result<Vec<u32>, String> {
        Ok(self.pids(|proc| proc.group == group))
    }

    fn all(&self) -> Result<Vec<u32>, String> {
        if *self.scan_fails.lock().unwrap() {
            return Err("the process list could not be read".into());
        }
        Ok(self.rows.lock().unwrap().keys().copied().collect())
    }

    fn footprint(&self, pid: u32) -> Result<u64, String> {
        match self.rows.lock().unwrap().get(&pid) {
            Some(Row::Live(_, bytes)) => Ok(*bytes),
            _ => Err(format!("process {pid} has no footprint")),
        }
    }
}

impl Signals for Table {
    fn group(&self, group: u32, sig: Sig) -> Result<(), String> {
        self.sent.lock().unwrap().push((format!("g{group}"), sig));
        if sig == Sig::Kill {
            let members = self.pids(|proc| proc.group == group);
            for pid in members {
                self.exit(pid);
            }
        }
        Ok(())
    }

    fn process(&self, pid: u32, sig: Sig) -> Result<(), String> {
        self.sent.lock().unwrap().push((format!("p{pid}"), sig));
        if sig == Sig::Kill {
            self.exit(pid);
        }
        Ok(())
    }
}

/// A shared table a watch can own, through the seam.
#[derive(Debug, Clone, Default)]
pub struct Shared(pub std::sync::Arc<Table>);

impl ProcSource for Shared {
    fn read(&self, pid: u32) -> Read {
        self.0.read(pid)
    }
    fn children(&self, parent: u32) -> Result<Vec<u32>, String> {
        self.0.children(parent)
    }
    fn group(&self, group: u32) -> Result<Vec<u32>, String> {
        ProcSource::group(self.0.as_ref(), group)
    }
    fn all(&self) -> Result<Vec<u32>, String> {
        self.0.all()
    }
    fn footprint(&self, pid: u32) -> Result<u64, String> {
        self.0.footprint(pid)
    }
}

impl Signals for Shared {
    fn group(&self, group: u32, sig: Sig) -> Result<(), String> {
        Signals::group(self.0.as_ref(), group, sig)
    }
    fn process(&self, pid: u32, sig: Sig) -> Result<(), String> {
        self.0.process(pid, sig)
    }
}
