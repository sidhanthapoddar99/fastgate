//! A graph that has grown far beyond what its newest results take, and one whose folder is moved
//! away while others use it.

use super::damage::read;
use crate::model::*;
use crate::tests::play::make::{self, end, name, outcome, print, starts};
use crate::{Graph, RunGraph, Trouble};
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use std::cell::Cell;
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

fn begun(graph: Graph) -> Graph {
    let new = graph.begin_anew(Duration::ZERO).expect("a new graph");
    new.expect("nobody is at it")
}

/// A fold that goes on, or a process that is stopped in the middle of a write, holds nobody up.
#[test]
fn a_graph_that_somebody_is_at_is_not_begun_anew() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut graph = Graph::open(folder.path()).expect("a graph");
    result(&mut graph, 1);
    for lock in ["1-write", "1-fold"] {
        let file = open_lock_file(&folder.path().join(lock)).expect("its file");
        let _at_it = FileLock::exclusive(file).expect("its lock");
        let same = Graph::open(folder.path()).expect("the same graph");
        let begun = same.begin_anew(Duration::ZERO).expect("an answer");
        assert!(begun.is_none(), "somebody holds {lock}");
    }
    let known = graph.find(&[print("work", 1)]).expect("the same graph");
    assert!(known[0].is_some());
}

/// Wherever the time is up, the look breaks off at once and nobody knows, so nothing goes.
#[test]
fn a_look_that_is_stopped_never_says_that_a_graph_has_outgrown_its_results() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut graph = Graph::open(folder.path()).expect("a graph");
    for n in 0..180 {
        result(&mut graph, n);
    }
    let looks = Cell::new(0);
    let mut ends_at = |end: u32| {
        looks.set(0);
        let stop = || looks.replace(looks.get() + 1) == end;
        graph.has_outgrown(&stop).expect("an answer")
    };
    assert!(ends_at(u32::MAX));
    for end in 0..looks.get() {
        assert!(!ends_at(end), "look {end}");
        assert_eq!(looks.get(), end + 1);
    }
}

/// A large checkout with one small result is no reason to begin anew each day.
#[test]
fn what_the_files_of_a_worktree_are_is_no_growth() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut graph = Graph::open(folder.path()).expect("a graph");
    let files: Vec<String> = (0..9000).map(|n| format!("src/part/file{n}.rs")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let names = make::names(&mut graph, &files);
    let files = names.iter().map(|name| (*name, print("text", 1)));
    let list = NewSnapshot {
        parent: None,
        files: files.collect(),
    };
    let piece = Piece {
        snapshots: vec![list],
        ..Piece::default()
    };
    let snapshot = graph.add(&piece).expect("a list").snapshots[0];
    result(&mut graph, 1);
    assert!(
        graph.has_outgrown(&|| false).expect("an answer"),
        "no worktree points at the list"
    );
    let worktree = Worktree {
        path: print("tree", 1),
        snapshot,
        used: Vec::new(),
    };
    let piece = Piece {
        worktrees: vec![worktree],
        ..Piece::default()
    };
    graph.add(&piece).expect("a worktree");
    for when in ["in the log", "folded"] {
        assert!(!graph.has_outgrown(&|| false).expect("an answer"), "{when}");
        graph.fold(&|| false).expect("a fold");
    }
}

#[test]
fn a_graph_has_outgrown_a_hundred_times_its_newest_results_and_begins_anew() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut graph = Graph::open(folder.path()).expect("a graph");
    for n in 0..60 {
        result(&mut graph, n);
    }
    assert!(
        !graph.has_outgrown(&|| false).expect("an answer"),
        "60 versions"
    );
    graph.fold(&|| false).expect("a fold");
    assert!(
        !graph.has_outgrown(&|| false).expect("an answer"),
        "and folded"
    );
    for n in 60..180 {
        result(&mut graph, n);
    }
    assert!(
        graph.has_outgrown(&|| false).expect("an answer"),
        "180 versions"
    );
    graph.fold(&|| false).expect("a fold");
    assert!(
        graph.has_outgrown(&|| false).expect("an answer"),
        "and folded"
    );

    let mut other = Graph::open(folder.path()).expect("the graph");
    let mut new = begun(graph);
    let last = print("work", 179);
    assert_eq!(new.find(&[last]).expect("an answer"), [None]);
    assert!(!folder.path().join("1-spoiled").exists(), "nothing is kept");
    assert!(matches!(other.find(&[last]), Err(Trouble::Renewed)));
    // One that found it too large at the same time leaves the new one alone.
    result(&mut new, 200);
    let mut second = begun(other);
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
