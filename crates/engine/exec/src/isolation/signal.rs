//! Reaching every process of a run's tree, whichever Linux backend holds it: listing its members
//! and signalling them. A signal goes only to a process that descends from this one, read after
//! its pidfd is open, so a reused process ID is never signalled.

use super::{group, systemd};
use rustix::process::Signal;
use std::collections::BTreeSet;
use std::path::Path;

/// A run's tree as the launcher that leads it names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tree<'a> {
    /// A systemd slice, by its cgroup folder: every process in it and below it.
    Slice(&'a Path),
    /// The processes below this one, which started `direct` and reaps the rest as their
    /// subreaper.
    Group { direct: u32 },
}

impl Tree<'_> {
    /// The live processes of the tree now.
    pub fn members(self) -> Result<BTreeSet<u32>, String> {
        match self {
            Tree::Slice(dir) => systemd::members::members(dir),
            Tree::Group { direct } => {
                group::members::members(direct).map(|found| found.into_keys().collect())
            }
        }
    }

    /// Sends `signal` to every process of the tree that descends from this process.
    pub fn signal(self, signal: Signal) -> Result<(), String> {
        match self {
            Tree::Slice(dir) => systemd::members::members(dir)
                .and_then(|candidates| group::members::signal_descendants(candidates, signal)),
            Tree::Group { direct } => group::members::signal(direct, signal),
        }
    }
}
