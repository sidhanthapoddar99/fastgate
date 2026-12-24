//! A graph that has grown far beyond what its newest results take, and one whose folder is moved
//! away while others use it.

use super::damage::read;
use crate::model::*;
use crate::tests::play::make::{self, end, name, outcome, print, starts};
use crate::{Graph, RunGraph, Trouble};
use std::sync::mpsc;
use std::time::Duration;

/// A result of the work `n` of one name, with a detail of its own of about 3 KB.
fn result(graph: &mut Graph, n: u64) {
    let names = make::names(graph, &["test a"]);
    let reads = make::set(graph, 1, &names);
    let detail = NewDetail {
        print: print("detail", n),
        version: 1,
        bytes: n.to_le_bytes().repeat(400),
    };
    let piece = Piece {
        details: vec![detail],
        ..Piece::default()
    };
    let details = graph.add(&piece).expect("a detail").details;
    let start = Start {
        work: print("work", n),
        name: names[0],
        scope: print("work", n),
        run: n,
    };
    let attempt = graph.add(&starts(&[start])).expect("a start").attempts[0];
    let mut outcome = outcome(State::Green, print("proof", n), reads, n);
    outcome.details = vec![(1, details[0])];
    let added = graph.add(&end(attempt, How::Judged(outcome)));
    added.expect("an end");
}

#[test]
fn a_graph_has_outgrown_a_hundred_times_its_newest_results_and_begins_anew() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut graph = Graph::open(folder.path()).expect("a graph");
    for n in 0..60 {
        result(&mut graph, n);
    }
    assert!(!graph.has_outgrown().expect("an answer"), "60 versions");
    graph.fold(&|| false).expect("a fold");
    assert!(!graph.has_outgrown().expect("an answer"), "and folded");
    for n in 60..180 {
        result(&mut graph, n);
    }
    assert!(graph.has_outgrown().expect("an answer"), "180 versions");
    graph.fold(&|| false).expect("a fold");
    assert!(graph.has_outgrown().expect("an answer"), "and folded");

    let mut other = Graph::open(folder.path()).expect("the graph");
    let mut new = graph.begin_anew().expect("a new graph");
    let last = print("work", 179);
    assert_eq!(new.find(&[last]).expect("an answer"), [None]);
    assert!(!folder.path().join("1-spoiled").exists(), "nothing is kept");
    assert!(matches!(other.find(&[last]), Err(Trouble::Renewed)));
    // One that found it too large at the same time leaves the new one alone.
    result(&mut new, 200);
    let mut second = other.begin_anew().expect("the new graph");
    let known = second.find(&[print("work", 200)]).expect("an answer");
    assert!(known[0].is_some());
}

#[test]
fn only_a_long_log_wants_a_fold_and_tells_it_without_being_opened() {
    let folder = tempfile::tempdir().expect("a folder");
    assert!(!Graph::is_long(folder.path()), "no graph");
    let mut graph = Graph::open(folder.path()).expect("a graph");
    result(&mut graph, 1);
    assert!(!graph.wants_fold() && !Graph::is_long(folder.path()));
    let long = NewName {
        text: vec![b'x'; 1 << 20],
        ..name(1, "long")
    };
    let piece = Piece {
        names: vec![long],
        ..Piece::default()
    };
    graph.add(&piece).expect("a name");
    assert!(graph.wants_fold() && Graph::is_long(folder.path()));
    graph.fold(&|| false).expect("a fold");
    assert!(!graph.wants_fold() && !Graph::is_long(folder.path()));
}

/// The writer waits for the lock of a folder that goes away under it. What it writes must not go
/// into the folder that nobody looks at any more as if all were well.
#[test]
fn whoever_waits_while_the_folder_is_moved_away_learns_that_its_graph_is_gone() {
    let place = tempfile::tempdir().expect("a folder");
    let (folder, aside) = (place.path().join("graph"), place.path().join("aside"));
    let mut graph = Graph::open(&folder).expect("a graph");
    result(&mut graph, 1);
    let before = read(&folder);
    let (tell, told) = mpsc::channel();
    let writer = Graph::while_still(&folder, Duration::ZERO, || {
        let writer = std::thread::spawn(move || {
            let written = graph.add(&make::red(print("work", 1)));
            tell.send(()).expect("the test listens");
            written.map(|_| ())
        });
        let early = told.recv_timeout(Duration::from_millis(200));
        assert!(early.is_err(), "it waits as long as the lock is held");
        let second = Graph::while_still(&folder, Duration::from_millis(20), || ());
        assert!(matches!(second, Ok(None)), "somebody is at it: {second:?}");
        std::fs::rename(&folder, &aside).expect("a move");
        writer
    });
    let writer = writer.expect("the locks").expect("nobody else is at it");
    let written = writer.join().expect("no panic");
    assert!(written.is_err(), "{written:?}");
    assert_eq!(read(&aside), before, "nothing came into what was moved");
    // The next one makes a new graph in the old place, and it knows nothing.
    let mut new = Graph::open(&folder).expect("a new graph");
    assert_eq!(new.find(&[print("work", 1)]).expect("an answer"), [None]);
}
