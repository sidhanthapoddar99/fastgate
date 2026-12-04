//! Tracks only descriptors that can contribute to one candidate fingerprint.

use super::{Actor, Call, Interval};
use std::collections::BTreeMap;
use std::path::PathBuf;

type Table = u64;
type File = (Table, i32);

#[derive(Default)]
pub(in crate::trace::question::cargo) struct Descriptors {
    number: Table,
    tables: BTreeMap<u32, Table>,
    opened: BTreeMap<File, Open>,
}

#[derive(Clone)]
pub(in crate::trace::question::cargo) struct Open {
    pub path: PathBuf,
    pub call: Call,
    pub actor: Actor,
    pub kind: Kind,
    pub end: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::trace::question::cargo) enum Kind {
    Read,
    Truncate,
    Create,
}

impl Descriptors {
    fn table(&mut self, pid: u32) -> Table {
        *self.tables.entry(pid).or_insert_with(|| {
            self.number += 1;
            self.number
        })
    }

    pub fn born(&mut self, parent: u32, child: u32, shared: bool) {
        if shared {
            let table = self.table(parent);
            self.tables.insert(child, table);
        }
    }

    pub fn leave(&mut self, pid: u32) {
        if let Some(table) = self.tables.remove(&pid)
            && !self.tables.values().any(|other| *other == table)
        {
            self.opened.retain(|&(number, _), _| table != number);
        }
    }

    pub fn get(&mut self, pid: u32, fd: i32) -> Option<&mut Open> {
        let table = self.table(pid);
        self.opened.get_mut(&(table, fd))
    }

    pub fn install(&mut self, fd: i32, open: Open) {
        let table = self.table(open.call.1);
        self.opened.insert((table, fd), open);
    }

    pub fn replace(&mut self, pid: u32, fd: i32, time: Interval) -> Option<PathBuf> {
        let table = self.table(pid);
        let open = self.opened.remove(&(table, fd))?;
        (time.start < open.end).then_some(open.path)
    }

    pub fn clear_range(&mut self, pid: u32, min: u32, max: u32) -> Vec<PathBuf> {
        let table = self.table(pid);
        let mut paths = Vec::new();
        self.opened.retain(|&(number, fd), open| {
            if number == table && (min..=max).contains(&(fd as u32)) {
                paths.push(open.path.clone());
                false
            } else {
                true
            }
        });
        paths
    }
}
