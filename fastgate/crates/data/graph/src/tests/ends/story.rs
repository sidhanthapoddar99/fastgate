//! A story: random pieces that follow from one another, and what the judge says after each.

use crate::model::*;
use crate::tests::judge::Judge;
use crate::tests::play::dice::Dice;
use crate::tests::play::world::{World, work};
use crate::{Graph, RunGraph};
use std::ops::RangeInclusive;

/// What a graph says of everything that a power cut may touch.
#[derive(PartialEq)]
pub(super) struct Said {
    works: Vec<Option<Work>>,
    worktrees: Vec<Worktree>,
    names: Vec<Option<Name>>,
    above: Vec<Name>,
    last: Last,
}

/// How many names, sets, details and snapshots there are, and the last place in the order.
type Last = ([u32; 4], Seq);

trait HasLast: RunGraph {
    fn last(&self) -> Last;
}

impl HasLast for Graph {
    fn last(&self) -> Last {
        (self.news.counts(), self.news.seq)
    }
}

impl HasLast for Judge {
    fn last(&self) -> Last {
        self.counts()
    }
}

fn said(graph: &mut impl HasLast, prints: &[Print]) -> Said {
    let works: Vec<Print> = (0..60).map(work).collect();
    Said {
        works: graph.find(&works).expect("an answer"),
        worktrees: graph.worktrees().expect("an answer"),
        names: graph.numbers(prints).expect("an answer"),
        above: match graph.last().0[0] {
            0 => Vec::new(),
            names => graph
                .walk(&[Name(0), Name(names - 1)], Way::Up)
                .expect("an answer"),
        },
        last: graph.last(),
    }
}

/// Pieces that follow from one another, and what the judge says after each of them.
pub(super) struct Story {
    pub(super) pieces: Vec<Piece>,
    /// One more than the pieces: the first is before any.
    pub(super) after: Vec<Said>,
    prints: Vec<Print>,
}

impl Story {
    pub(super) fn new(dice: &mut Dice, len: usize) -> Self {
        let pieces = pieces(&mut Judge::new(), dice, len);
        let names = pieces.iter().flat_map(|p| &p.names);
        let prints: Vec<Print> = names.map(|name| name.print).collect();
        let mut judge = Judge::new();
        let mut after = vec![said(&mut judge, &prints)];
        for piece in &pieces {
            judge.add(piece).expect("a piece");
            after.push(said(&mut judge, &prints));
        }
        Self {
            pieces,
            after,
            prints,
        }
    }

    /// After which of the pieces in `could` it was as `graph` says now. Two that leave the same
    /// behind can be told again, so the first one that fits will do. `why` tells more of a failure.
    pub(super) fn holds(
        &self,
        graph: &mut Graph,
        could: RangeInclusive<usize>,
        why: impl FnOnce() -> String,
    ) -> usize {
        let found = said(graph, &self.prints);
        let holds = could.clone().find(|&i| self.after[i] == found);
        holds.unwrap_or_else(|| {
            panic!(
                "the graph says nothing that was so after {could:?}, but what was so after {:?}: \
                 {:?}. {}",
                self.after.iter().position(|said| *said == found),
                found.last,
                why(),
            )
        })
    }
}

/// Random pieces, of which each may speak of what `graph` gave out for the ones before.
pub(super) fn pieces(graph: &mut impl RunGraph, dice: &mut Dice, len: usize) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut world = World::new(&mut Recording(graph, &mut pieces), dice);
    while pieces.len() < len {
        let piece = world.piece(dice);
        world.learn(graph.add(&piece).expect("a piece"));
        pieces.push(piece);
    }
    pieces
}

/// Keeps what is written to a graph.
struct Recording<'a, G>(&'a mut G, &'a mut Vec<Piece>);

impl<G: RunGraph> RunGraph for Recording<'_, G> {
    fn add(&mut self, piece: &Piece) -> crate::Answer<Added> {
        self.1.push(piece.clone());
        self.0.add(piece)
    }
    fn find(&mut self, works: &[Print]) -> crate::Answer<Vec<Option<Work>>> {
        self.0.find(works)
    }
    fn accept(&mut self, chosen: &[Chosen]) -> crate::Answer<Vec<bool>> {
        self.0.accept(chosen)
    }
    fn entries(&mut self, set: NameSet) -> crate::Answer<Vec<Entry>> {
        self.0.entries(set)
    }
    fn detail(&mut self, detail: Detail) -> crate::Answer<(u16, Vec<u8>)> {
        self.0.detail(detail)
    }
    fn numbers(&mut self, names: &[Print]) -> crate::Answer<Vec<Option<Name>>> {
        self.0.numbers(names)
    }
    fn text(&mut self, name: Name) -> crate::Answer<(u8, Vec<u8>)> {
        self.0.text(name)
    }
    fn walk(&mut self, from: &[Name], way: Way) -> crate::Answer<Vec<Name>> {
        self.0.walk(from, way)
    }
    fn worktrees(&mut self) -> crate::Answer<Vec<Worktree>> {
        self.0.worktrees()
    }
    fn contents(&mut self, at: Snapshot) -> crate::Answer<Vec<(Name, Print)>> {
        self.0.contents(at)
    }
    fn fold(&mut self, stop: &dyn Fn() -> bool) -> crate::Answer<crate::Folded> {
        self.0.fold(stop)
    }
}

/// Whether somebody may act on what the piece says, so that it must be on the disk by then. The
/// graph has the same rule, and this is not that one.
pub(super) fn is_told(piece: &Piece) -> bool {
    let told = |end: &crate::End| match &end.how {
        How::Judged(outcome) => matches!(outcome.state, State::Red | State::Flaky),
        how => *how == How::Lost,
    };
    piece.ends.iter().any(told) || piece.reds.len() + piece.withdrawn.len() > 0
}
