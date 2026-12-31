//! Which processes belong to a tree that no kernel holds. A member is a process in one of the
//! tree's process groups, a process in the tree's own session when it leads one, or a child of a
//! member, found by its parent link. A member keeps its place when it leaves its group or starts a
//! session of its own: it is then counted as escaped, and still stopped and waited for.
//!
//! The tracker learns of members from fork events where the platform sends them, and from a full
//! scan of the user's processes. Every member it ever saw is kept, by ID and birth, so a census can
//! show each one ended, and a ledger can name each one after the tracker's own process dies.

use super::source::{Proc, ProcSource, Read};
use fastgate_base::process::Identity;
use std::collections::{BTreeMap, BTreeSet};

/// The members of one tree, as far as they were seen.
#[derive(Debug, Clone)]
pub struct Tracker {
    /// The session the tree started in. A member in another one left it by starting its own.
    session: u32,
    /// Whether the tree leads `session`, so every process in it is a member.
    owns_session: bool,
    /// The process groups the tree started.
    groups: BTreeSet<u32>,
    /// This process, which watches the tree and is never one of its members.
    watcher: u32,
    /// Every member seen, in the order seen. A reused ID is a new member.
    seen: Vec<Identity>,
    /// Whether each member in `seen` was shown ended.
    ended: Vec<bool>,
    /// Which members in `seen` were seen outside the tree's groups and session.
    escaped: BTreeSet<usize>,
    /// How many members in `seen` a ledger already names.
    written: usize,
}

impl Tracker {
    /// A tree that started in `session`, watched by the process `watcher`. `owns_session` makes
    /// every process in the session a member.
    pub fn new(session: u32, owns_session: bool, watcher: u32) -> Self {
        Self {
            session,
            owns_session,
            groups: BTreeSet::new(),
            watcher,
            seen: Vec::new(),
            ended: Vec::new(),
            escaped: BTreeSet::new(),
            written: 0,
        }
    }

    pub fn session(&self) -> u32 {
        self.session
    }

    pub fn owns_session(&self) -> bool {
        self.owns_session
    }

    /// The process groups the tree started.
    pub fn groups(&self) -> &BTreeSet<u32> {
        &self.groups
    }

    /// Records a process group the tree started, with its leader.
    pub fn add_group(&mut self, leader: &Proc) {
        self.groups.insert(leader.group);
        self.admit(leader);
    }

    /// Every member seen, escapees included.
    pub fn members(&self) -> &[Identity] {
        &self.seen
    }

    /// The members not yet shown ended.
    pub fn unended(&self) -> Vec<Identity> {
        self.seen
            .iter()
            .zip(&self.ended)
            .filter(|(_, ended)| !**ended)
            .map(|(member, _)| member.clone())
            .collect()
    }

    /// Notes that `member` was shown ended.
    pub fn ended(&mut self, member: &Identity) {
        if let Some(index) = self.index(member) {
            self.ended[index] = true;
        }
    }

    /// How many members were seen outside the tree's groups and session.
    pub fn escaped(&self) -> u32 {
        u32::try_from(self.escaped.len()).unwrap_or(u32::MAX)
    }

    /// Live members currently outside the tree's groups and session, in discovery order.
    pub fn live_escaped(&self) -> Vec<Identity> {
        self.escaped
            .iter()
            .filter(|&&index| !self.ended[index])
            .map(|&index| self.seen[index].clone())
            .collect()
    }

    /// Updates escape state when an already-tracked member is observed live (for instance, after
    /// calling `setsid`).
    pub fn observe(&mut self, proc: &Proc) {
        if let Some(index) = self.index(&proc.identity)
            && self.outside(proc)
        {
            self.escaped.insert(index);
        }
    }

    /// Marks every member seen so far as written to the ledger.
    pub fn mark_written(&mut self) {
        self.written = self.seen.len();
    }

    /// The members no ledger names yet. Call [`Self::mark_written`] only once the write succeeds.
    pub fn unwritten(&self) -> Option<&[Identity]> {
        (self.written < self.seen.len()).then_some(self.seen.as_slice())
    }

    /// Takes `proc` as a member, as a sweep does for each process a ledger or a scan named;
    /// whether it is new.
    pub fn take(&mut self, proc: &Proc) -> bool {
        self.admit(proc)
    }

    /// Whether `pid` names a member that has not been shown ended.
    pub fn tracks(&self, pid: u32) -> bool {
        self.seen
            .iter()
            .zip(&self.ended)
            .any(|(member, ended)| member.pid == pid && !ended)
    }

    /// Whether `proc` belongs to the tree by its own group or session, without its ancestry.
    fn placed(&self, proc: &Proc) -> bool {
        self.groups.contains(&proc.group) || (self.owns_session && proc.session == self.session)
    }

    /// Whether `proc` is outside the tree's groups and session.
    fn outside(&self, proc: &Proc) -> bool {
        proc.session != self.session || !(self.owns_session || self.groups.contains(&proc.group))
    }

    fn index(&self, member: &Identity) -> Option<usize> {
        self.seen.iter().position(|seen| seen == member)
    }

    /// Takes `proc` as a member; whether it is new.
    fn admit(&mut self, proc: &Proc) -> bool {
        if proc.identity.pid == self.watcher {
            return false;
        }
        let (index, new) = match self.index(&proc.identity) {
            Some(index) => {
                self.ended[index] = false;
                (index, false)
            }
            None => {
                self.seen.push(proc.identity.clone());
                self.ended.push(false);
                (self.seen.len() - 1, true)
            }
        };
        if self.outside(proc) {
            self.escaped.insert(index);
        }
        new
    }

    /// The children of the member `parent` after it forked; the new members found. When no new
    /// child is found by its parent, the child or its parent may have exited first, and a
    /// grandchild left to launchd is still in the tree's group until it leaves, so the groups are
    /// read too.
    pub fn forked(&mut self, source: &dyn ProcSource, parent: u32) -> Result<Vec<Proc>, String> {
        if !self.tracks(parent) {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        for pid in source.children(parent)? {
            if let Read::Live(child) = source.read(pid)
                && child.parent == parent
                && self.admit(&child)
            {
                found.push(child);
            }
        }
        if found.is_empty() {
            let mut pids = Vec::new();
            for group in &self.groups {
                pids.extend(source.group(*group)?);
            }
            for pid in pids {
                if let Read::Live(proc) = source.read(pid)
                    && self.placed(&proc)
                    && self.admit(&proc)
                {
                    found.push(proc);
                }
            }
        }
        Ok(found)
    }

    /// Reads every process the user runs, and takes each one that belongs to the tree by its
    /// group, its session or its parent link; the new members found. A member reused by another
    /// process is left out, because only a process born as a member's child, or placed in the
    /// tree's group or session, belongs to it.
    pub fn scan(&mut self, source: &dyn ProcSource) -> Result<Vec<Proc>, String> {
        let mut pids: BTreeSet<u32> = source.all()?.into_iter().collect();
        for group in &self.groups {
            pids.extend(source.group(*group)?);
        }
        pids.extend(self.seen.iter().map(|member| member.pid));
        let mut children = BTreeMap::<u32, Vec<Proc>>::new();
        let mut queue = Vec::new();
        for pid in pids {
            let Read::Live(proc) = source.read(pid) else {
                continue;
            };
            if self.index(&proc.identity).is_some() || self.placed(&proc) {
                queue.push(proc);
            } else {
                children.entry(proc.parent).or_default().push(proc);
            }
        }
        let mut found = Vec::new();
        while let Some(proc) = queue.pop() {
            if let Some(below) = children.remove(&proc.identity.pid) {
                queue.extend(below);
            }
            if self.admit(&proc) {
                found.push(proc);
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests;
