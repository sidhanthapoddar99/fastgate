//! What one piece becomes: numbers for its things, a place in the order for its records, and the
//! check of each green under the write lock.

use crate::check::Line;
use crate::format::bytes::{put, put_sized};
use crate::format::coding::{one_each, put_outcome, put_set, put_snapshot};
use crate::format::table::Thing;
use crate::log::payload::{
    ENDS, GROUPS, JUDGED, LOST, Owner, Payload, REDS, SNAPSHOTS, STARTS, STOPPED, WITHDRAWN,
    WORKTREES, put_worktree,
};
use crate::model::*;
use crate::{Answer, Graph, Trouble};
use std::collections::{HashMap, HashSet};

/// A piece on its way into one frame. The write lock is held.
pub(super) struct Writing<'a> {
    graph: &'a Graph,
    pub(super) out: Payload,
    pub(super) added: Added,
    seq: Seq,
    /// What this piece itself has said so far.
    reds: HashSet<Print>,
    withdrawn: HashSet<Name>,
    closed: HashSet<Seq>,
}

impl<'a> Writing<'a> {
    pub(super) fn new(graph: &'a Graph) -> Self {
        Self {
            graph,
            out: Payload::default(),
            added: Added::default(),
            seq: graph.news.seq,
            reds: HashSet::new(),
            withdrawn: HashSet::new(),
            closed: HashSet::new(),
        }
    }

    fn next_seq(&mut self) -> Seq {
        self.seq.0 += 1;
        self.seq
    }

    /// The number of a printed thing, which is written when it is new.
    fn printed(
        &mut self,
        thing: Thing,
        print: Print,
        new: &mut HashMap<Print, u32>,
        value: impl FnOnce(&mut Vec<u8>),
    ) -> Answer<u32> {
        if let Some(&number) = new.get(&print) {
            return Ok(number);
        }
        if let Some(number) = self.graph.number(thing, print)? {
            return Ok(number);
        }
        let number = self.graph.news.next(thing) + new.len() as u32;
        let mut bytes = Vec::new();
        value(&mut bytes);
        let out = self.out.record(thing.place());
        out.extend_from_slice(&print.0);
        put_sized(out, &bytes);
        new.insert(print, number);
        Ok(number)
    }

    pub(super) fn things(&mut self, piece: &Piece) -> Answer<()> {
        let mut new = HashMap::new();
        for name in &piece.names {
            let number = self.printed(Thing::Name, name.print, &mut new, |out| {
                out.push(name.kind);
                out.extend_from_slice(&name.text);
            })?;
            self.added.names.push(Name(number));
        }
        let mut new = HashMap::new();
        for set in &piece.sets {
            self.names(set.entries.iter().map(|e| e.name))?;
            let value = |out: &mut Vec<u8>| put_set(out, &set.entries);
            let number = self.printed(Thing::Set, set.print, &mut new, value)?;
            self.added.sets.push(NameSet(number));
        }
        let mut new = HashMap::new();
        for detail in &piece.details {
            let number = self.printed(Thing::Detail, detail.print, &mut new, |out| {
                out.extend(detail.version.to_le_bytes());
                out.extend_from_slice(&detail.bytes);
            })?;
            self.added.details.push(Detail(number));
        }
        for snapshot in &piece.snapshots {
            self.names(snapshot.files.iter().map(|(name, _)| *name))?;
            if let Some(parent) = snapshot.parent {
                self.graph.known(Thing::Snapshot, parent.0)?;
            }
            let mut value = Vec::new();
            put_snapshot(&mut value, snapshot.parent, &snapshot.files);
            put_sized(self.out.record(SNAPSHOTS), &value);
            let number = self.graph.news.next(Thing::Snapshot) + self.added.snapshots.len() as u32;
            self.added.snapshots.push(Snapshot(number));
        }
        Ok(())
    }

    fn names(&self, mut names: impl Iterator<Item = Name>) -> Answer<()> {
        names.try_for_each(|name| self.graph.known(Thing::Name, name.0))
    }

    pub(super) fn records(&mut self, piece: &Piece) -> Answer<()> {
        for &(name, set) in &piece.groups {
            self.names([name].into_iter())?;
            self.graph.known(Thing::Set, set.0)?;
            let out = self.out.record(GROUPS);
            put(out, u64::from(name.0));
            put(out, u64::from(set.0));
        }
        for &name in &piece.withdrawn {
            self.names([name].into_iter())?;
            self.next_seq();
            self.withdrawn.insert(name);
            put(self.out.record(WITHDRAWN), u64::from(name.0));
        }
        for &scope in &piece.reds {
            self.next_seq();
            self.reds.insert(scope);
            self.out.record(REDS).extend_from_slice(&scope.0);
        }
        piece.ends.iter().try_for_each(|end| self.end(end))?;
        piece.waited.iter().try_for_each(|it| self.waited(it))?;
        piece
            .starts
            .iter()
            .try_for_each(|start| self.start(start))?;
        for worktree in &piece.worktrees {
            self.names(worktree.used.iter().map(|(name, _)| *name))?;
            self.graph.known(Thing::Snapshot, worktree.snapshot.0)?;
            let used = one_each(&worktree.used);
            let out = self.out.record(WORKTREES);
            put_worktree(out, worktree.path, worktree.snapshot.0, &used);
        }
        Ok(())
    }

    fn end(&mut self, end: &End) -> Answer<()> {
        let Attempt {
            work,
            scope,
            started,
        } = end.attempt;
        let stored = self.graph.stored(work)?;
        let owner = stored.map(|s| s.owner).filter(|o| o.scope == scope);
        let owner = owner.ok_or(Trouble::Unknown("attempt"))?;
        let (line, open) = self.graph.line(owner)?;
        let mine = |o: &Open| (o.started, o.work) == (started, work);
        let is_open = open.iter().any(mine) && self.closed.insert(started);
        let in_time = is_open && self.is_behind(line, owner, started);
        match &end.how {
            How::Judged(outcome) if outcome.state == State::Green && !in_time => {
                self.added.refused.push(end.attempt);
                self.close(owner, started, STOPPED, is_open);
            }
            How::Judged(outcome) => self.judged(owner, started, outcome)?,
            How::Lost => {
                self.close(owner, started, LOST, is_open);
                if is_open {
                    self.reds.insert(scope);
                }
            }
            How::Stopped => self.close(owner, started, STOPPED, is_open),
        }
        Ok(())
    }

    /// Whether `started` is after all that speaks against the work, this piece included.
    fn is_behind(&self, line: Line, owner: Owner, started: Seq) -> bool {
        line.is_behind(started)
            && !self.reds.contains(&owner.scope)
            && !self.withdrawn.contains(&owner.name)
    }

    fn waited(&mut self, waiting: &Waiting) -> Answer<()> {
        let Attempt {
            work,
            scope,
            started,
        } = waiting.attempt;
        let stored = match waiting.life == self.graph.log.head.life {
            true => self.graph.stored(work)?,
            false => None,
        };
        let owner = stored.map(|s| s.owner).filter(|o| o.scope == scope);
        if let Some(owner) = owner {
            let (line, _) = self.graph.line(owner)?;
            if self.is_behind(line, owner, started) {
                return self.judged(owner, started, &waiting.outcome);
            }
        }
        self.added.refused.push(waiting.attempt);
        Ok(())
    }

    /// Writes a green that an older graph has shown to count. No attempt is open for it, so a process
    /// that dies at any time leaves none.
    pub(super) fn carried(&mut self, owner: Owner, green: &Outcome) -> Answer<()> {
        self.names([owner.name].into_iter())?;
        self.judged(owner, Seq(self.seq.0 + 1), green)
    }

    /// Ends an attempt with no outcome. One that has ended already says nothing.
    fn close(&mut self, owner: Owner, started: Seq, how: u8, is_open: bool) {
        if is_open {
            self.next_seq();
            let out = self.out.owner(ENDS, owner);
            out.push(how);
            put(out, started.0);
        }
    }

    fn judged(&mut self, owner: Owner, started: Seq, outcome: &Outcome) -> Answer<()> {
        self.graph.known(Thing::Set, outcome.reads.0)?;
        if let Some(found) = outcome.found {
            self.graph.known(Thing::Set, found.names.0)?;
        }
        if let Some(snapshot) = outcome.snapshot {
            self.graph.known(Thing::Snapshot, snapshot.0)?;
        }
        self.names(outcome.made.iter().map(|(name, _)| *name))?;
        for (_, detail) in &outcome.details {
            self.graph.known(Thing::Detail, detail.0)?;
        }
        if outcome.state != State::Green {
            self.reds.insert(owner.scope);
        }
        let seq = self.next_seq();
        let mut value = Vec::new();
        put_outcome(&mut value, outcome, started, seq);
        let out = self.out.owner(ENDS, owner);
        out.push(JUDGED);
        put_sized(out, &value);
        Ok(())
    }

    fn start(&mut self, start: &Start) -> Answer<()> {
        let Start {
            work,
            name,
            scope,
            run,
        } = *start;
        self.names([name].into_iter())?;
        let owner = Owner { work, name, scope };
        let known = self.graph.stored(work)?;
        if known.is_some_and(|known| known.owner != owner) {
            return Err(Trouble::Unknown("work with this name and scope"));
        }
        let started = self.next_seq();
        put(self.out.owner(STARTS, owner), run);
        self.added.attempts.push(Attempt {
            work,
            scope,
            started,
        });
        Ok(())
    }
}
