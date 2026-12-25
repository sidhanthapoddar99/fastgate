//! Power cuts and kills. After each one the graph must say what it said after some piece, and that
//! piece must not lie before the last one that was confirmed. So a red that was told is there, with
//! every start and every record that came before it.

use super::disk_image::{Files, Recorder};
use super::story::{Story, is_told};
use crate::model::*;
use crate::tests::fold_while;
use crate::tests::play::children::{Plays, each_seed};
use crate::tests::play::dice::Dice;
use crate::{Graph, RunGraph};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    /// The power goes: what was not synced may be lost.
    Power,
    /// Only the process is gone. The system has all that it wrote.
    Kill,
}

/// How far a run of the story came at each recorded step.
struct Run {
    recorder: Recorder,
    /// For each piece: the step at which it began, the step at which it was confirmed.
    began: Vec<(usize, usize)>,
    /// The first piece of this run.
    from: usize,
    /// How many pieces the runs before this one had begun.
    ///
    /// A cut can lose the front of a record and leave its end and the records behind it. When the
    /// very same piece is written again and that write is cut off too, the old rest fits to it. The
    /// check sums only allow that for the same history, so the graph then says what was so once.
    before: usize,
    folds: usize,
    /// Pieces that came while a fold changed the logs.
    during: usize,
    _folder: tempfile::TempDir,
}

impl Run {
    /// Tells the pieces from `from` on, by two processes in turns, to a graph that lies in `files`.
    fn new(story: &Story, files: Files, from: usize, len: usize, dice: &mut Dice) -> Self {
        let folder = crate::tests::folder();
        let recorder = Recorder::start(folder.path(), files);
        let open = || Graph::open(folder.path()).expect("the graph after a cut");
        let mut graphs = [open(), open()];
        let began = Rc::new(RefCell::new(Vec::new()));
        let tell = {
            let (steps, began) = (recorder.counter(), Rc::clone(&began));
            move |graph: &mut Graph, piece: &Piece| {
                let start = steps();
                graph.add(piece).expect("a piece");
                began.borrow_mut().push((start, steps()));
            }
        };
        let (mut folds, mut during) = (0, 0);
        let mut pieces = story.pieces.iter().skip(from).take(len);
        while let Some(piece) = pieces.next() {
            let graph = &mut graphs[dice.below(2) as usize];
            tell(graph, piece);
            if dice.one_in(6) {
                let more = pieces.by_ref().take(dice.below(4) as usize);
                let more: Vec<Piece> = more.cloned().collect();
                (folds, during) = (folds + 1, during + more.len());
                let (mut other, tell) = (open(), tell.clone());
                let what = move || more.iter().for_each(|piece| tell(&mut other, piece));
                fold_while(graph, Box::new(what));
            }
        }
        let began = began.take();
        Self {
            recorder,
            before: 0,
            began,
            from,
            folds,
            during,
            _folder: folder,
        }
    }

    fn steps(&self) -> usize {
        self.recorder.record().len()
    }

    /// Ends it all after `step`, and returns the files and how much of the story they hold.
    fn end(&self, story: &Story, end: End, step: usize, dice: &mut Dice) -> (Files, usize) {
        let files = match end {
            End::Power => self.recorder.record().cut(step, dice),
            End::Kill => self.recorder.record().killed(step, dice),
        };
        let folder = crate::tests::folder();
        for (name, content) in &files {
            std::fs::write(folder.path().join(name), content).expect("a file");
        }
        let began = self
            .began
            .iter()
            .filter(|(start, _)| *start <= step)
            .count();
        let lasting = |(i, (_, told)): (usize, &(usize, usize))| {
            *told <= step && (end == End::Kill || is_told(&story.pieces[self.from + i]))
        };
        let told = self.began.iter().enumerate().rposition(lasting);
        let least = self.from + told.map_or(0, |i| i + 1);
        let could = least..=self.before.max(self.from + began);
        let mut graph = Graph::open(folder.path()).expect("the graph after a cut");
        let holds = story.holds(&mut graph, could, || {
            let sizes = files.iter().map(|(name, content)| (name, content.len()));
            let sizes: Vec<_> = sizes.collect();
            let (all, steps) = (self.steps(), self.recorder.record().steps());
            format!("It ended by {end:?} at step {step} of {all} with {sizes:?}, after {steps}")
        });
        (files, holds)
    }
}

#[test]
fn an_end_at_any_step_leaves_what_was_confirmed() {
    let test = "tests::ends::power::an_end_at_any_step_leaves_what_was_confirmed";
    let (mut folds, mut during) = (0, 0);
    let plays = Plays {
        all: 8,
        together: 1,
    };
    let played = each_seed(test, &plays, |seed| {
        let mut dice = Dice::new(seed + 1000);
        let story = Story::new(&mut dice, 40);
        let run = Run::new(&story, Files::new(), 0, 40, &mut dice);
        (folds, during) = (folds + run.folds, during + run.during);
        for step in 0..=run.steps() {
            for _ in 0..8 {
                run.end(&story, End::Power, step, &mut dice);
            }
            run.end(&story, End::Kill, step, &mut dice);
            run.end(&story, End::Kill, step, &mut dice);
        }
    });
    let all = folds > 0 && during > 0;
    assert!(!played || all, "no story had a fold with pieces in it");
}

#[test]
fn a_graph_goes_on_after_one_end_after_another() {
    let test = "tests::ends::power::a_graph_goes_on_after_one_end_after_another";
    let plays = Plays {
        all: 24,
        together: 1,
    };
    each_seed(test, &plays, |seed| {
        let mut dice = Dice::new(seed + 2000);
        let story = Story::new(&mut dice, 120);
        let (mut files, mut holds, mut before) = (Files::new(), 0, 0);
        while Some(&story.after[holds]) != story.after.last() {
            let len = 1 + dice.below(12) as usize;
            let mut run = Run::new(&story, files, holds, len, &mut dice);
            run.before = before;
            before = before.max(run.from + run.began.len());
            // Now and then nothing is cut, so that the story comes to its end.
            let step = match dice.one_in(4) {
                true => run.steps(),
                false => dice.below(run.steps() as u64 + 1) as usize,
            };
            let end = if dice.one_in(3) {
                End::Kill
            } else {
                End::Power
            };
            (files, holds) = run.end(&story, end, step, &mut dice);
        }
    });
}
