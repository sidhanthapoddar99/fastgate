//! Random pieces, folds and reopenings, with every answer compared with the judge's.
//!
//! `FG_GRAPH_SEEDS=all` plays three times as many, as a release does, `FG_GRAPH_SEEDS=1000` more
//! than that, and `FG_GRAPH_SEEDS=40..41` one again.

use super::both::{Both, same};
use super::children::{Plays, each_seed};
use super::dice::Dice;
use super::world::{WORKS, World, random_name, work};
use crate::model::*;
use crate::tests::judge::Judge;
use crate::{Folded, Graph, RunGraph};

/// The answers for some works, and whether some proofs still count.
pub(in crate::tests) fn compare_works(graph: &mut impl RunGraph, dice: &mut Dice, works: &[Print]) {
    let found = graph.find(works).expect("an answer");
    let mut chosen = Vec::new();
    for (&work, known) in works.iter().zip(found) {
        let Some(known) = known else { continue };
        let mine = known.open.first().map(|open| open.started);
        for proof in known.proofs.iter().chain(&known.last) {
            chosen.push(Chosen {
                work,
                proof: proof.outcome.proof,
                asked: proof.outcome.asked,
                mine: if dice.one_in(2) { mine } else { None },
            });
        }
    }
    graph.accept(&chosen).expect("an answer");
}

/// Every question about everything.
fn compare_all(both: &mut Both, world: &World, dice: &mut Dice) {
    let works: Vec<Print> = (0..WORKS + 2).map(work).collect();
    compare_works(both, dice, &works);
    for &set in &world.sets {
        both.entries(set).expect("a set");
    }
    for &detail in &world.details {
        both.detail(detail).expect("a detail");
    }
    for &name in &world.names {
        both.text(name).expect("a name");
    }
    let mut prints: Vec<Print> = (0..20).map(|_| random_name(dice).print).collect();
    prints.push(Print::ABSENT);
    both.numbers(&prints).expect("numbers");
    for way in [Way::Up, Way::Down] {
        let from: Vec<Name> = (0..3).map(|_| dice.of(&world.names)).collect();
        both.walk(&from, way).expect("a walk");
    }
    let paths = both.worktrees().expect("worktrees").into_iter();
    for path in paths.map(|worktree| worktree.path).chain([Print::ABSENT]) {
        both.worktree(path).expect("a worktree");
    }
    for &snapshot in &world.snapshots {
        both.contents(snapshot).expect("a snapshot");
    }
    let (old, new) = (dice.of(&world.snapshots), dice.of(&world.snapshots));
    let set = dice.of(&world.sets);
    let ours = both.graph.difference(old, new, set).expect("a difference");
    let judged = both.judge.difference(old, new, set);
    assert_eq!(ours, judged.expect("a difference"));
}

/// How often each layer was there, so that a test which never folds cannot pass for one that does.
#[derive(Default, Debug)]
struct Seen {
    folds: u32,
    middles: u32,
    on_top: u32,
    refused: usize,
    waited: usize,
    counting: usize,
}

fn play(seed: u64, steps: u32, seen: &mut Seen) {
    let mut dice = Dice::new(seed);
    let mut both = Both::new();
    let mut world = World::new(&mut both, &mut dice);
    world.life = Some(both.graph.log.head.life);
    // Another process, which looks only now and then.
    let mut other = Graph::open(both.folder.path()).expect("the same graph");
    for step in 0..steps {
        let piece = world.piece(&mut dice);
        let added = both.add(&piece).expect("a piece");
        seen.refused += added.refused.len();
        let late = |it: &&Waiting| !added.refused.contains(&it.attempt);
        seen.waited += piece.waited.iter().filter(late).count();
        world.learn(added);
        let works: Vec<Print> = (0..6).map(|_| work(dice.low(WORKS + 2))).collect();
        compare_works(&mut both, &mut dice, &works);
        if dice.one_in(15) {
            compare_works(
                &mut Seconded(&mut other, &mut both.judge),
                &mut dice,
                &works,
            );
        }
        if dice.one_in(20) {
            let mut left = dice.below(6);
            let stop = std::cell::Cell::new(left);
            left = 0;
            let stopped = both.graph.fold(&|| {
                stop.set(stop.get().wrapping_sub(1));
                stop.get() == left
            });
            seen.folds += u32::from(stopped.expect("a fold") == Folded::Done);
            seen.middles += u32::from(both.graph.log.head.middle != 0);
            seen.on_top += u32::from(both.graph.packs.iter().any(|pack| pack.below() != 0));
        }
        if dice.one_in(40) {
            both.reopen();
        }
        if step % 60 == 59 {
            compare_all(&mut both, &world, &mut dice);
        }
    }
    let works: Vec<Print> = (0..WORKS).map(work).collect();
    let found = both.find(&works).expect("an answer");
    seen.counting += found
        .iter()
        .flatten()
        .map(|w| w.proofs.len())
        .sum::<usize>();
}

/// Another process's graph, held against the same judge.
struct Seconded<'a>(&'a mut Graph, &'a mut Judge);

macro_rules! seconded {
    ($self:ident.$call:ident($with:expr)) => {{
        let ours = $self.0.$call($with).expect("an answer");
        same(
            "the other process",
            &ours,
            &$self.1.$call($with).expect("an answer"),
        );
        Ok(ours)
    }};
}

impl RunGraph for Seconded<'_> {
    fn find(&mut self, works: &[Print]) -> crate::Answer<Vec<Option<Work>>> {
        seconded!(self.find(works))
    }
    fn accept(&mut self, chosen: &[Chosen]) -> crate::Answer<Vec<bool>> {
        seconded!(self.accept(chosen))
    }
    fn add(&mut self, piece: &Piece) -> crate::Answer<Added> {
        seconded!(self.add(piece))
    }
    fn entries(&mut self, set: NameSet) -> crate::Answer<Vec<Entry>> {
        seconded!(self.entries(set))
    }
    fn detail(&mut self, detail: Detail) -> crate::Answer<(u16, Vec<u8>)> {
        seconded!(self.detail(detail))
    }
    fn numbers(&mut self, names: &[Print]) -> crate::Answer<Vec<Option<Name>>> {
        seconded!(self.numbers(names))
    }
    fn text(&mut self, name: Name) -> crate::Answer<(u8, Vec<u8>)> {
        seconded!(self.text(name))
    }
    fn walk(&mut self, from: &[Name], way: Way) -> crate::Answer<Vec<Name>> {
        let ours = self.0.walk(from, way)?;
        assert_eq!(ours, self.1.walk(from, way)?);
        Ok(ours)
    }
    fn worktrees(&mut self) -> crate::Answer<Vec<Worktree>> {
        self.0.worktrees()
    }
    fn contents(&mut self, at: Snapshot) -> crate::Answer<Vec<(Name, Print)>> {
        seconded!(self.contents(at))
    }
    fn fold(&mut self, stop: &dyn Fn() -> bool) -> crate::Answer<Folded> {
        self.0.fold(stop)
    }
}

#[test]
fn random_pieces_and_folds_give_what_the_judge_gives() {
    let test = "tests::play::random::random_pieces_and_folds_give_what_the_judge_gives";
    let mut seen = Seen::default();
    // What it judges at the end comes by chance, so one play alone may miss a part of it.
    let plays = Plays {
        all: 24,
        together: 2,
    };
    if each_seed(test, &plays, |seed| play(seed, 400, &mut seen)) {
        let counts = [seen.refused, seen.waited, seen.counting];
        let layers = [seen.folds, seen.middles, seen.on_top];
        let all = layers.iter().all(|count| *count > 0) && counts.iter().all(|count| *count > 0);
        assert!(all, "the plays left something out: {seen:?}");
    }
}
