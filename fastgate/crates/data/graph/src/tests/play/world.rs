//! Random pieces about a small world, so that they meet each other often.

use super::dice::Dice;
use super::make::print;
use crate::RunGraph;
use crate::model::*;

/// What a random writer may speak of.
pub(in crate::tests) struct World {
    pub(in crate::tests) names: Vec<Name>,
    pub(in crate::tests) sets: Vec<NameSet>,
    pub(in crate::tests) details: Vec<Detail>,
    pub(in crate::tests) snapshots: Vec<Snapshot>,
    pub(in crate::tests) attempts: Vec<Attempt>,
    /// Attempts that were stopped while their green waited for a word.
    pub(in crate::tests) waiting: Vec<Attempt>,
    /// The graph that they are of.
    pub(in crate::tests) life: Option<u64>,
}

pub(in crate::tests) const WORKS: u64 = 60;
const SCOPES: u64 = 20;
const TREES: u64 = 4;

pub(in crate::tests) fn work(n: u64) -> Print {
    print("work", n)
}

/// Most works have a scope with others, and some are their own.
pub(in crate::tests) fn scope(n: u64) -> Print {
    if n % 5 == 4 {
        work(n)
    } else {
        print("scope", n % SCOPES)
    }
}

pub(in crate::tests) fn random_name(dice: &mut Dice) -> NewName {
    let n = dice.below(100_000);
    let text = match dice.below(8) {
        0 => Vec::new(),
        1 => vec![0xff, 0x00, n as u8],
        2 => vec![b'x'; dice.below(5000) as usize],
        _ => format!("src/part{}/file{n}.rs", n % 13).into_bytes(),
    };
    let tag = String::from_utf8_lossy(&text).into_owned();
    NewName {
        kind: dice.below(3) as u8,
        print: print(&tag, n % 7),
        text,
    }
}

impl World {
    pub(in crate::tests) fn new(graph: &mut impl RunGraph, dice: &mut Dice) -> Self {
        let names = (0..30).map(|_| random_name(dice)).collect();
        let piece = Piece {
            names,
            details: vec![NewDetail {
                print: print("detail", 1 << 40),
                version: 1,
                bytes: b"first".to_vec(),
            }],
            snapshots: vec![NewSnapshot {
                parent: None,
                files: Vec::new(),
            }],
            sets: vec![NewSet {
                print: print("set", 1 << 40),
                entries: Vec::new(),
            }],
            ..Piece::default()
        };
        let added = graph.add(&piece).expect("a start");
        Self {
            names: added.names,
            sets: added.sets,
            details: added.details,
            snapshots: added.snapshots,
            attempts: Vec::new(),
            waiting: Vec::new(),
            life: None,
        }
    }

    fn contents(&self, dice: &mut Dice, most: u64) -> Vec<(Name, Print)> {
        let content = |n| {
            if n == 0 {
                Print::ABSENT
            } else {
                print("content", n)
            }
        };
        let names = dice.some(&self.names, most);
        let with = |name| (name, content(dice.below(5)));
        names.into_iter().map(with).collect()
    }

    pub(in crate::tests) fn outcome(&self, dice: &mut Dice, state: State) -> Outcome {
        let optional = |dice: &mut Dice, kind| match dice.below(3) {
            0 => print(kind, dice.below(2)),
            _ => Print::ABSENT,
        };
        let found = Found {
            names: dice.of(&self.sets),
            complete: !dice.one_in(4),
        };
        Outcome {
            proof: print("proof", dice.below(3)),
            asked: optional(dice, "asked"),
            reads: dice.of(&self.sets),
            found: dice.one_in(2).then_some(found),
            state,
            run: dice.below(5),
            at: dice.below(1 << 40),
            tied: optional(dice, "tied"),
            snapshot: dice.one_in(2).then(|| dice.of(&self.snapshots)),
            made: self.contents(dice, 3),
            details: (0..dice.below(3))
                .map(|role| (role as u8, dice.of(&self.details)))
                .collect(),
        }
    }

    fn how(&self, dice: &mut Dice) -> How {
        match dice.below(10) {
            0 => How::Stopped,
            1 => How::Lost,
            2 => How::Judged(self.outcome(dice, State::Red)),
            3 => How::Judged(self.outcome(dice, State::Flaky)),
            _ => How::Judged(self.outcome(dice, State::Green)),
        }
    }

    pub(in crate::tests) fn starts(&self, dice: &mut Dice, most: u64) -> Vec<Start> {
        let start = |dice: &mut Dice| {
            let n = dice.low(WORKS);
            Start {
                work: work(n),
                name: self.names[(n % 11) as usize],
                scope: scope(n),
                run: dice.below(4),
            }
        };
        (0..dice.below(most + 1)).map(|_| start(dice)).collect()
    }

    /// Ends of attempts, of which a few have ended before.
    pub(in crate::tests) fn ends(&mut self, dice: &mut Dice, most: u64) -> Vec<End> {
        let mut ends = Vec::new();
        for _ in 0..dice.below(most + 1).min(self.attempts.len() as u64) {
            let at = dice.below(self.attempts.len() as u64) as usize;
            let attempt = match dice.one_in(10) {
                true => self.attempts[at],
                false => self.attempts.swap_remove(at),
            };
            let how = self.how(dice);
            if how == How::Stopped {
                self.waiting.push(attempt);
            }
            ends.push(End { attempt, how });
            if self.attempts.is_empty() {
                break;
            }
        }
        ends
    }

    /// Greens whose word came, of attempts that were stopped at some time before.
    fn waited(&mut self, dice: &mut Dice) -> Vec<Waiting> {
        let life = self.life.filter(|_| !self.waiting.is_empty());
        let Some(life) = life else {
            return Vec::new();
        };
        let at = dice.below(self.waiting.len() as u64) as usize;
        vec![Waiting {
            life,
            attempt: self.waiting.swap_remove(at),
            outcome: self.outcome(dice, State::Green),
        }]
    }

    /// New names, sets, details, snapshots and worktrees.
    fn things(&self, dice: &mut Dice, piece: &mut Piece) {
        let entry = |dice: &mut Dice| Entry {
            role: dice.below(3) as u8,
            name: dice.of(&self.names),
        };
        piece.names = (0..dice.low(40)).map(|_| random_name(dice)).collect();
        piece.sets = (0..dice.below(4))
            .map(|_| {
                let entries: Vec<_> = (0..dice.low(200)).map(|_| entry(dice)).collect();
                let mut own = entries.clone();
                own.sort_unstable();
                own.dedup();
                NewSet {
                    print: print(&format!("{own:?}"), 0),
                    entries,
                }
            })
            .collect();
        piece.details = (0..dice.below(3))
            .map(|_| {
                let n = dice.below(200);
                NewDetail {
                    print: print("detail", n),
                    version: n as u16,
                    bytes: vec![n as u8; n as usize * 3],
                }
            })
            .collect();
        piece.groups = (0..dice.below(3))
            .map(|_| (dice.of(&self.names), dice.of(&self.sets)))
            .collect();
        piece.snapshots = (0..dice.below(3))
            .map(|_| NewSnapshot {
                parent: (!dice.one_in(4)).then(|| dice.of(&self.snapshots)),
                files: self.contents(dice, 20),
            })
            .collect();
        piece.worktrees = (0..dice.below(2))
            .map(|_| Worktree {
                path: print("tree", dice.below(TREES)),
                snapshot: dice.of(&self.snapshots),
                used: self.contents(dice, 5),
            })
            .collect();
    }

    pub(in crate::tests) fn piece(&mut self, dice: &mut Dice) -> Piece {
        let mut piece = Piece::default();
        if dice.one_in(3) {
            self.things(dice, &mut piece);
        }
        if dice.one_in(12) {
            piece.withdrawn.push(self.names[dice.below(11) as usize]);
        }
        if dice.one_in(10) {
            piece.reds.push(scope(dice.low(WORKS)));
        }
        piece.ends = self.ends(dice, 4);
        piece.starts = self.starts(dice, 3);
        if self.life.is_some() && dice.one_in(4) {
            piece.waited = self.waited(dice);
        }
        piece
    }

    pub(in crate::tests) fn learn(&mut self, added: Added) {
        self.names.extend(added.names);
        self.sets.extend(added.sets);
        self.details.extend(added.details);
        self.snapshots.extend(added.snapshots);
        self.attempts.extend(added.attempts);
    }
}
