//! Reaching every process of a run's tree, whichever Linux backend holds it: listing its members
//! and signalling them. A signal goes only to a process that descends from this one, read after
//! its pidfd is open, so a reused process ID is never signalled.

use super::group::asking::Asked;
use super::{group, systemd};
use fastgate_base::bounded_io;
use rustix::process::Signal;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

/// A run's tree as the launcher that leads it names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tree<'a> {
    /// A systemd slice, by its cgroup folder: every process in it and below it.
    Slice(&'a Path),
    /// The processes below this one, which started `direct` and reaps the rest as their
    /// subreaper.
    Group { direct: u32 },
    /// One process that this one started, inside the tree of an enclosing run.
    Alone { direct: u32 },
}

impl Tree<'_> {
    /// The live processes of the tree now.
    pub fn members(self) -> Result<BTreeSet<u32>, String> {
        match self {
            Tree::Slice(dir) => systemd::members::members(dir),
            Tree::Group { direct } => {
                group::members::members(direct).map(|found| found.into_keys().collect())
            }
            Tree::Alone { direct } => Ok(BTreeSet::from([direct])),
        }
    }

    /// Sends `signal` to every process of the tree that descends from this process, to a parent
    /// before its children.
    pub fn signal(self, signal: Signal) -> Result<(), String> {
        group::members::signal_descendants(ordered(self.members()?, signal), signal)
    }

    /// Kills every process of the tree but another fastgate that was asked to end. That one then has
    /// nothing left to wait for, and can still report what it knows.
    pub fn cut(self, asked: &Asked) -> Result<(), String> {
        let mut found = self.members()?;
        found.retain(|pid| !asked.is_relay(*pid));
        group::members::signal_descendants(found, Signal::KILL)
    }

    /// Asks the tree to end, as [`Asked::ask`] does. The first process that could not be reached is
    /// an error, once all were tried.
    pub fn ask(self, asked: &mut Asked) -> Result<(), String> {
        let mut unlisted = None;
        let missed = asked.ask(Instant::now() + bounded_io::READ_TIMEOUT, || {
            self.members()
                .map(group::tree::parents_first)
                .unwrap_or_else(|why| {
                    unlisted.get_or_insert(why);
                    Vec::new()
                })
        });
        let fault = unlisted.or_else(|| missed.into_iter().next().map(|(_, why)| why));
        fault.map_or(Ok(()), Err)
    }
}

/// `found` in the order in which `signal` goes out. No process sees a `SIGKILL`, so it needs none.
pub(super) fn ordered(found: BTreeSet<u32>, signal: Signal) -> Vec<u32> {
    match signal {
        Signal::KILL => found.into_iter().collect(),
        _ => group::tree::parents_first(found),
    }
}
