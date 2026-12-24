//! A fold that another process does, from its beginning to its end, between any two looks at the disk
//! that an answer takes.

use super::both::Both;
use super::dice::Dice;
use super::world::{WORKS, World, work};
use crate::model::*;
use crate::tests::before_read;
use crate::{Answer, Folded, Graph, RunGraph};
use std::path::Path;

/// Asks again and again while a fold passes, one look later each time, until there is none left.
fn at_every_read<T>(mut setup: impl FnMut(&Path) -> T, ask: impl Fn(&Path, &mut T) -> Answer<()>) {
    let mut dice = Dice::new(3);
    let mut both = Both::new();
    let mut world = World::new(&mut both, &mut dice);
    for number in 0.. {
        for _ in 0..4 {
            let piece = world.piece(&mut dice);
            world.learn(both.add(&piece).expect("a piece"));
        }
        let folder = both.folder.path();
        let mut with = setup(folder);
        let mut other = Graph::open(folder).expect("the same graph");
        let fold = move || assert_eq!(other.fold(&|| false).expect("a fold"), Folded::Done);
        let (answer, was_there) = before_read(number, Box::new(fold), || ask(folder, &mut with));
        answer.unwrap_or_else(|why| panic!("a fold before look {number}: {why}"));
        if !was_there {
            assert!(number > 5, "only {number} looks");
            return;
        }
    }
}

#[test]
fn a_graph_opens_while_a_fold_passes() {
    at_every_read(|_| (), |folder, ()| Graph::open(folder).map(drop));
}

#[test]
fn an_open_graph_answers_while_a_fold_passes() {
    let works: Vec<Print> = (0..WORKS).map(work).collect();
    let open = |folder: &Path| {
        let mut graph = Graph::open(folder).expect("a graph");
        // It stands on files that the next folds take away.
        graph.fold(&|| false).expect("a fold");
        let mut fresh = Graph::open(folder).expect("a graph");
        let judged = Graph::open(folder)
            .and_then(|mut graph| graph.find(&works))
            .expect("an answer");
        fresh.numbers(&[]).expect("an answer");
        (fresh, judged)
    };
    at_every_read(open, |_, (graph, judged)| {
        assert_eq!(&graph.find(&works)?, judged);
        graph.walk(&[Name(0)], Way::Up)?;
        graph.worktrees()?;
        graph.worktree(Print::ABSENT)?;
        Ok(())
    });
}
