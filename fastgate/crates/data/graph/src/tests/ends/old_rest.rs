//! What an end leaves behind the end of a log, and in a log that a fold had not finished. It must
//! never come back in a history that is not its own, and a log that was confirmed is never passed
//! over.

use super::damage::{read, write};
use super::disk_image::{Files, Recorder};
use crate::log::Mark;
use crate::model::*;
use crate::tests::fold_while;
use crate::tests::play::both::Both;
use crate::tests::play::dice::Dice;
use crate::tests::play::make::{self, starts};
use crate::tests::play::world::work;
use crate::{Graph, RunGraph, Trouble};
use std::path::Path;

const FRAMES: usize = 8192;

/// A start of the work `n`, by one run or another. All are as long as each other.
fn start(n: u64, run: u64) -> Piece {
    starts(&[Start {
        work: work(n),
        name: Name(0),
        scope: work(n),
        run,
    }])
}

/// Which of the works 1 to 4 a new reader finds.
fn known(folder: &Path) -> Vec<u64> {
    let mut graph = Graph::open(folder).expect("a graph");
    let known = |n: &u64| graph.find(&[work(*n)]).expect("an answer")[0].is_some();
    (1..5).filter(known).collect()
}

/// The files of a graph with four starts, and where the frame of the first one lies.
fn four_starts() -> (Both, Files, std::ops::Range<usize>) {
    let mut both = Both::new();
    make::names(&mut both, &["a test"]);
    let from = both.graph.log.end as usize;
    both.add(&start(1, 1)).expect("a start");
    let to = both.graph.log.end as usize;
    for n in 2..5 {
        both.add(&start(n, 1)).expect("a start");
    }
    let files = read(both.folder.path());
    (both, files, from..to)
}

fn log(files: &mut Files) -> &mut Vec<u8> {
    files.values_mut().next_back().expect("a log")
}

#[test]
fn a_rest_stays_gone_when_the_lost_piece_comes_again() {
    let (_both, mut files, first) = four_starts();
    assert_eq!(known(write(&files).path()), [1, 2, 3, 4]);
    log(&mut files)[first.start + 8] ^= 1;
    let folder = write(&files);
    assert!(known(folder.path()).is_empty());
    let mut graph = Graph::open(folder.path()).expect("the graph");
    graph.add(&start(1, 1)).expect("the same start");
    assert_eq!(known(folder.path()), [1]);
}

/// The piece that takes the place of the lost one is as long, and the zeros after it were lost.
#[test]
fn a_rest_does_not_follow_another_piece() {
    let (_both, mut files, first) = four_starts();
    log(&mut files)[first.start + 8] ^= 1;
    let folder = write(&files);
    let mut graph = Graph::open(folder.path()).expect("the graph");
    graph.add(&start(1, 2)).expect("the start of another run");
    let mut other = read(folder.path());
    let new = log(&mut other)[first.clone()].to_vec();
    assert_ne!(new, log(&mut files)[first.clone()], "the pieces differ");
    log(&mut files)[first].copy_from_slice(&new);
    assert_eq!(known(write(&files).path()), [1]);
}

/// Every state of the disk in a fold while a start and then a red came, with the first frame of the
/// new log spoiled where there is one.
#[test]
fn only_a_log_that_was_never_confirmed_is_passed_over() {
    let folder = crate::tests::folder();
    let recorder = Recorder::start(folder.path(), Files::new());
    let mut graph = Graph::open(folder.path()).expect("a graph");
    make::names(&mut graph, &["a test"]);
    graph.add(&start(1, 1)).expect("a start");
    let mut other = Graph::open(folder.path()).expect("the same graph");
    let from = recorder.record().len();
    let what = move || {
        other.add(&start(2, 1)).expect("a start");
        let red = Piece {
            reds: vec![work(2)],
            ..Piece::default()
        };
        other.add(&red).expect("a red");
    };
    fold_while(&mut graph, Box::new(what));
    let is_made = |log: &[u8], mark: Mark| log[4096 + 512 * mark as usize..][..12] != [0; 12];
    let (mut passed_over, mut spoiled) = (0, 0);
    for step in from..=recorder.record().len() {
        let mut files = recorder.record().killed(step, &mut Dice::new(1));
        let logs = files.keys().filter(|name| name.ends_with(".log")).count();
        let new = files.iter_mut().rfind(|(name, _)| name.ends_with(".log"));
        let new = new.expect("a log").1;
        if logs < 2 || new.len() <= FRAMES || !is_made(new, Mark::Used) {
            continue;
        }
        let confirmed = is_made(new, Mark::Synced);
        new[FRAMES + 8] ^= 1;
        let folder = write(&files);
        let opened = Graph::open(folder.path());
        if confirmed {
            assert!(
                matches!(opened, Err(Trouble::Spoiled { .. })),
                "step {step}"
            );
            spoiled += 1;
        } else {
            let found = opened.expect("the older log").find(&[work(2)]);
            let found = found.expect("an answer").remove(0).expect("the work");
            assert_eq!(found.last_red, Seq(3), "step {step}");
            passed_over += 1;
        }
    }
    assert!(passed_over > 0 && spoiled > 0, "{passed_over}, {spoiled}");
}

/// A log that a fold could not remove holds less than the one after it. When that one is gone, the
/// graph is spoiled and not young again.
#[test]
fn a_log_that_was_left_is_not_the_graph_again() {
    let folder = crate::tests::folder();
    let recorder = Recorder::start(folder.path(), Files::new());
    let mut graph = Graph::open(folder.path()).expect("a graph");
    make::names(&mut graph, &["a test"]);
    let from = recorder.record().len();
    graph.fold(&|| false).expect("a fold");
    let left = 4096 + 512 * Mark::Left as usize;
    let is_left = |log: &[u8]| log.get(left..left + 12).is_some_and(|mark| mark != [0; 12]);
    let steps = from..=recorder.record().len();
    let mut files = steps
        .map(|step| recorder.record().killed(step, &mut Dice::new(1)))
        .find(|files| files.values().any(|log| is_left(log)))
        .expect("a moment with the old log marked and still there");
    assert_eq!(known(write(&files).path()), Vec::<u64>::new());
    let newest = files.keys().rfind(|name| name.ends_with(".log"));
    let newest = newest.expect("a log").clone();
    files.remove(&newest);
    let folder = write(&files);
    let opened = Graph::open(folder.path());
    assert!(matches!(opened, Err(Trouble::Spoiled { .. })));
}
