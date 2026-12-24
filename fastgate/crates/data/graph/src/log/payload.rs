//! What one frame says: ten lists in a fixed order, each with its length in front.
//!
//! The records that decide get their place in the order from where they stand: withdrawals, reds,
//! ends and starts, one after another.

use crate::format::bytes::{Bytes, put, put_sized};
use crate::format::coding::{put_owner, put_prints, read_owner};
use crate::format::table::{PRINTED, THINGS, Thing};
use crate::model::{Name, Open, Print, Seq};
use std::ops::Range;

pub(crate) const LISTS: usize = 10;

pub(crate) const SNAPSHOTS: usize = 3;
pub(crate) const GROUPS: usize = 4;
pub(crate) const WITHDRAWN: usize = 5;
pub(crate) const REDS: usize = 6;
pub(crate) const ENDS: usize = 7;
pub(crate) const STARTS: usize = 8;
pub(crate) const WORKTREES: usize = 9;

/// A frame that is being written.
#[derive(Default)]
pub(crate) struct Payload([(u64, Vec<u8>); LISTS]);

impl Payload {
    /// The place for one more record in a list.
    pub(crate) fn record(&mut self, list: usize) -> &mut Vec<u8> {
        self.0[list].0 += 1;
        &mut self.0[list].1
    }

    pub(crate) fn owner(&mut self, list: usize, owner: Owner) -> &mut Vec<u8> {
        let out = self.record(list);
        out.extend_from_slice(&owner.work.0);
        put_owner(out, owner.work, owner.name, owner.scope);
        out
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.iter().all(|(count, _)| *count == 0)
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.0.iter().map(|(_, b)| b.len() + 4).sum());
        for (count, list) in self.0 {
            put(&mut out, count);
            out.extend(list);
        }
        out
    }
}

/// The work that a record is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) work: Print,
    pub(crate) name: Name,
    pub(crate) scope: Print,
}

pub(crate) const STOPPED: u8 = 0;
pub(crate) const LOST: u8 = 1;
pub(crate) const JUDGED: u8 = 2;

/// Hears what a frame says, in its order. A range is a place in the frame.
pub(crate) trait Listener {
    fn thing(&mut self, thing: Thing, print: Option<Print>, at: Range<usize>);
    fn group(&mut self, name: Name, set: u32);
    fn withdrawn(&mut self, name: Name);
    fn red(&mut self, scope: Print);
    fn stopped(&mut self, scope: Print, started: Seq, lost: bool);
    fn judged(&mut self, owner: Owner, at: Range<usize>) -> Option<()>;
    fn started(&mut self, owner: Owner, run: u64);
    fn worktree(&mut self, path: Print, snapshot: u32, used: Bytes<'_>) -> Option<()>;
}

/// Reads a frame. `None` when it is not one.
pub(crate) fn read(payload: &[u8], to: &mut impl Listener) -> Option<()> {
    let mut b = Bytes(payload);
    let len = payload.len();
    for thing in THINGS {
        each(&mut b, |b| {
            let print = match PRINTED.contains(&thing) {
                true => Some(b.print()?),
                false => None,
            };
            let part = b.sized()?;
            to.thing(thing, print, place(len, part, b));
            Some(())
        })?;
    }
    each(&mut b, |b| {
        to.group(Name(b.small()?), b.small()?);
        Some(())
    })?;
    records(&mut b, len, to)?;
    each(&mut b, |b| {
        let (path, snapshot) = (b.print()?, b.small()?);
        to.worktree(path, snapshot, Bytes(b.sized()?))
    })?;
    b.is_empty().then_some(())
}

/// The four lists that have places in the order.
fn records(b: &mut Bytes<'_>, len: usize, to: &mut impl Listener) -> Option<()> {
    each(b, |b| {
        to.withdrawn(Name(b.small()?));
        Some(())
    })?;
    each(b, |b| {
        to.red(b.print()?);
        Some(())
    })?;
    each(b, |b| {
        let owner = owner(b)?;
        match b.byte()? {
            JUDGED => {
                let part = b.sized()?;
                to.judged(owner, place(len, part, b))?;
            }
            how => to.stopped(owner.scope, Seq(b.number()?), how == LOST),
        }
        Some(())
    })?;
    each(b, |b| {
        let owner = owner(b)?;
        to.started(owner, b.number()?);
        Some(())
    })
}

/// Reads a list, of which the length stands in front.
fn each<'a>(b: &mut Bytes<'a>, mut read: impl FnMut(&mut Bytes<'a>) -> Option<()>) -> Option<()> {
    (0..b.number()?).try_for_each(|_| read(b))
}

/// Where a part that was just read lies in a frame that is this long.
fn place(len: usize, part: &[u8], rest: &Bytes<'_>) -> Range<usize> {
    let end = len - rest.0.len();
    end - part.len()..end
}

fn owner(b: &mut Bytes<'_>) -> Option<Owner> {
    let work = b.print()?;
    let (name, scope) = read_owner(b, work)?;
    Some(Owner { work, name, scope })
}

pub(crate) fn put_worktree(out: &mut Vec<u8>, path: Print, snapshot: u32, used: &[(Name, Print)]) {
    out.extend_from_slice(&path.0);
    put(out, u64::from(snapshot));
    let mut list = Vec::new();
    put_prints(&mut list, used);
    put_sized(out, &list);
}

/// A scope: its last red and its open attempts. Nothing at all when there is neither.
pub(crate) fn put_scope(out: &mut Vec<u8>, last_red: Seq, open: &[Open]) {
    if last_red == Seq(0) && open.is_empty() {
        return;
    }
    put(out, last_red.0);
    for attempt in open {
        put(out, attempt.started.0);
        out.extend_from_slice(&attempt.work.0);
        put(out, attempt.run);
    }
}

pub(crate) fn read_scope(bytes: &[u8]) -> Option<(Seq, Vec<Open>)> {
    let mut b = Bytes(bytes);
    if b.is_empty() {
        return Some((Seq(0), Vec::new()));
    }
    let last_red = Seq(b.number()?);
    let mut open = Vec::new();
    while !b.is_empty() {
        open.push(Open {
            started: Seq(b.number()?),
            work: b.print()?,
            run: b.number()?,
        });
    }
    Some((last_red, open))
}
