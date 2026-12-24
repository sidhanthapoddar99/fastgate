//! What the log says, in memory: all that is newer than the packed files.

use super::Head;
use super::payload::{self, Listener, Owner};
use crate::format::bytes::Bytes;
use crate::format::coding::{each_print, read_outcome};
use crate::format::links::Link;
use crate::format::table::{Counts, THINGS, Thing};
use crate::model::{Name, Open, Print, Seq, State};
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};
use std::ops::Range;

/// A print is a hash already, so its low half serves as one.
#[derive(Default)]
pub(crate) struct Low(u64);

impl Hasher for Low {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn write_u128(&mut self, key: u128) {
        self.0 = key as u64;
    }
}

pub(crate) type ByPrint<T> = HashMap<u128, T, BuildHasherDefault<Low>>;

/// Where something stands in the kept frames.
pub(crate) type Span = Range<usize>;

pub(crate) struct WorkNews {
    pub(crate) owner: Owner,
    pub(crate) outcomes: Vec<Span>,
}

#[derive(Default)]
pub(crate) struct ScopeNews {
    pub(crate) last_red: Seq,
    pub(crate) opened: Vec<Open>,
    pub(crate) closed: Vec<Seq>,
}

impl ScopeNews {
    /// Puts the news on top of what a packed file says.
    pub(crate) fn onto(&self, last_red: &mut Seq, open: &mut Vec<Open>) {
        *last_red = self.last_red.max(*last_red);
        open.extend(&self.opened);
        open.retain(|attempt| !self.closed.contains(&attempt.started));
    }
}

pub(crate) struct WorktreeNews {
    pub(crate) snapshot: u32,
    pub(crate) used: BTreeMap<Name, Print>,
}

/// Everything in the frames that were read since the last fold.
pub(crate) struct News {
    bytes: Vec<u8>,
    /// Where each frame ends in `bytes`.
    pub(crate) frames: Vec<usize>,
    /// The numbers and the place that stood in the log's head.
    pub(crate) first: Counts,
    things: [Vec<Span>; THINGS.len()],
    pub(crate) numbers: [ByPrint<u32>; THINGS.len()],
    pub(crate) seq: Seq,
    pub(crate) works: ByPrint<WorkNews>,
    pub(crate) scopes: ByPrint<ScopeNews>,
    pub(crate) withdrawn: BTreeMap<Name, Seq>,
    pub(crate) links: Vec<Link>,
    pub(crate) worktrees: ByPrint<WorktreeNews>,
}

impl News {
    pub(crate) fn new(head: &Head) -> Self {
        Self {
            bytes: Vec::new(),
            frames: Vec::new(),
            first: head.next,
            things: Default::default(),
            numbers: Default::default(),
            seq: Seq(head.seq),
            works: HashMap::default(),
            scopes: HashMap::default(),
            withdrawn: BTreeMap::new(),
            links: Vec::new(),
            worktrees: HashMap::default(),
        }
    }

    /// Takes in one more frame. `None` when it is not one.
    pub(crate) fn take(&mut self, frame: &[u8]) -> Option<()> {
        let from = self.bytes.len();
        self.bytes.extend_from_slice(frame);
        self.frames.push(self.bytes.len());
        payload::read(frame, &mut Taking { news: self, from })
    }

    pub(crate) fn at(&self, span: &Span) -> &[u8] {
        &self.bytes[span.clone()]
    }

    /// The frames after the first `count`.
    pub(crate) fn frames_after(&self, count: usize) -> Vec<&[u8]> {
        let start = |i: usize| if i == 0 { 0 } else { self.frames[i - 1] };
        let frame = |i: usize| &self.bytes[start(i)..self.frames[i]];
        (count..self.frames.len()).map(frame).collect()
    }

    /// The next number that a thing gets.
    pub(crate) fn next(&self, thing: Thing) -> u32 {
        self.first[thing.place()] + self.things[thing.place()].len() as u32
    }

    pub(crate) fn counts(&self) -> Counts {
        THINGS.map(|thing| self.next(thing))
    }

    pub(crate) fn thing(&self, thing: Thing, number: u32) -> Option<&[u8]> {
        let at = number.checked_sub(self.first[thing.place()])?;
        let span = self.things[thing.place()].get(at as usize)?;
        Some(self.at(span))
    }

    pub(crate) fn things(&self, thing: Thing) -> impl Iterator<Item = &[u8]> {
        self.things[thing.place()].iter().map(|span| self.at(span))
    }
}

/// The frame that starts at `from` in the kept bytes, while it is taken in.
struct Taking<'a> {
    news: &'a mut News,
    from: usize,
}

impl Taking<'_> {
    fn next_seq(&mut self) -> Seq {
        self.news.seq.0 += 1;
        self.news.seq
    }

    fn scope(&mut self, scope: Print) -> &mut ScopeNews {
        self.news.scopes.entry(scope.key()).or_default()
    }

    fn work(&mut self, owner: Owner) -> &mut WorkNews {
        let new = || WorkNews {
            owner,
            outcomes: Vec::new(),
        };
        self.news.works.entry(owner.work.key()).or_insert_with(new)
    }

    fn here(&self, at: &Range<usize>) -> Span {
        self.from + at.start..self.from + at.end
    }
}

impl Listener for Taking<'_> {
    fn thing(&mut self, thing: Thing, print: Option<Print>, at: Range<usize>) {
        let (number, span) = (self.news.next(thing), self.here(&at));
        self.news.things[thing.place()].push(span);
        if let Some(print) = print {
            self.news.numbers[thing.place()].insert(print.key(), number);
        }
    }

    fn group(&mut self, name: Name, set: u32) {
        self.news.links.push(Link::Read(name.0, set));
    }

    fn withdrawn(&mut self, name: Name) {
        let seq = self.next_seq();
        self.news.withdrawn.insert(name, seq);
    }

    fn red(&mut self, scope: Print) {
        let seq = self.next_seq();
        self.scope(scope).last_red = seq;
    }

    fn stopped(&mut self, scope: Print, started: Seq, lost: bool) {
        let seq = self.next_seq();
        let scope = self.scope(scope);
        scope.closed.push(started);
        if lost {
            scope.last_red = seq;
        }
    }

    fn judged(&mut self, owner: Owner, at: Range<usize>) -> Option<()> {
        let seq = self.next_seq();
        let span = self.here(&at);
        let proof = read_outcome(self.news.at(&span))?;
        if proof.seq != seq {
            return None;
        }
        let scope = self.scope(owner.scope);
        scope.closed.push(proof.started);
        if proof.outcome.state != State::Green {
            scope.last_red = seq;
        }
        self.work(owner).outcomes.push(span);
        let links = &mut self.news.links;
        links.push(Link::Read(owner.name.0, proof.outcome.reads.0));
        links.extend(
            proof
                .outcome
                .found
                .map(|f| Link::Found(owner.name.0, f.names.0)),
        );
        let made = proof.outcome.made.iter();
        links.extend(made.map(|(output, _)| Link::Made(owner.name.0, output.0)));
        Some(())
    }

    fn started(&mut self, owner: Owner, run: u64) {
        let started = self.next_seq();
        let work = owner.work;
        let open = Open { started, work, run };
        self.scope(owner.scope).opened.push(open);
        self.work(owner);
    }

    fn worktree(&mut self, path: Print, snapshot: u32, used: Bytes<'_>) -> Option<()> {
        let new = || WorktreeNews {
            snapshot,
            used: BTreeMap::new(),
        };
        let worktree = self.news.worktrees.entry(path.key()).or_insert_with(new);
        worktree.snapshot = snapshot;
        each_print(used, |name, work| {
            worktree.used.insert(name, work);
        })
    }
}
