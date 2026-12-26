//! A graph that has grown far beyond what its newest results take, and one whose folder is moved
//! away while others use it.

#[cfg(unix)]
use super::damage::read;
use crate::model::*;
use crate::tests::before_read;
use crate::tests::play::make::{self, end, name, outcome, print, starts};
use crate::{Graph, RunGraph, Trouble};
use fastgate_base::fs::flock::{FileLock, open_lock_file};
#[cfg(unix)]
use std::sync::mpsc;
use std::time::Duration;

/// The worktree `tree` used `work` last for `name`, and its files are `snapshot`.
pub(super) fn stands_on(graph: &mut Graph, tree: u64, snapshot: Snapshot, used: &[(Name, Print)]) {
    let worktree = Worktree {
        path: print("tree", tree),
        snapshot,
        used: used.to_vec(),
    };
    let piece = Piece {
        worktrees: vec![worktree],
        ..Piece::default()
    };
    graph.add(&piece).expect("a worktree");
}

/// A list of `files`, each with the content `text`.
pub(super) fn list(graph: &mut Graph, files: &[Name], text: u64) -> Snapshot {
    let list = NewSnapshot {
        parent: None,
        files: files
            .iter()
            .map(|name| (*name, print("text", text)))
            .collect(),
    };
    let piece = Piece {
        snapshots: vec![list],
        ..Piece::default()
    };
    graph.add(&piece).expect("a list").snapshots[0]
}

/// The newest result of a name, with a detail of its own of about 3 KB. It is of the work `n`, which
/// the one worktree used last.
pub(super) fn result(graph: &mut Graph, n: u64) {
    let empty = list(graph, &[], 0);
    result_in(graph, n, "test a", empty);
}

fn result_in(graph: &mut Graph, n: u64, name: &str, snapshot: Snapshot) {
    let names = make::names(graph, &[name]);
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
    stands_on(graph, 1, snapshot, &[(names[0], print("work", n))]);
}

pub(super) fn begun(graph: Graph) -> Graph {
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

/// A look whose time grows with the history would be broken off every day from some size on, and
/// that graph would never begin anew.
#[test]
fn a_look_at_a_graph_reads_its_newest_results_and_not_its_history() {
    let folder = crate::tests::folder();
    let mut graph = Graph::open(folder.path()).expect("a graph");
    for n in 0..2000 {
        result(&mut graph, n);
        if n % 100 == 99 {
            graph.fold(&|| false).expect("a fold");
        }
    }
    let mut fresh = Graph::open(folder.path()).expect("the graph");
    let few = 8 * fresh.packs.len();
    let look = || fresh.has_outgrown().expect("an answer");
    let (outgrown, long) = before_read(few, Box::new(|| {}), look);
    assert!(outgrown);
    assert!(!long, "it reads more than its newest results take");
}

/// A large checkout with one small result is no reason to begin anew each day.
#[test]
fn what_the_files_of_a_worktree_are_is_no_growth() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut graph = Graph::open(folder.path()).expect("a graph");
    let files: Vec<String> = (0..9000).map(|n| format!("src/part/file{n}.rs")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let names = make::names(&mut graph, &files);
    let files = list(&mut graph, &names, 1);
    result(&mut graph, 1);
    assert!(
        graph.has_outgrown().expect("an answer"),
        "no worktree points at the list"
    );
    stands_on(&mut graph, 1, files, &[]);
    for when in ["in the log", "folded"] {
        assert!(!graph.has_outgrown().expect("an answer"), "{when}");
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
    let mut new = begun(graph);
    let last = print("work", 179);
    let known = [last, print("work", 178)];
    let known = new.find(&known).expect("an answer");
    assert!(known[0].is_some() && known[1].is_none(), "only the newest");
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
    assert!(!Graph::is_long(folder.path()));
    let long = NewName {
        text: vec![b'x'; 1 << 20],
        ..name(1, "long")
    };
    let piece = Piece {
        names: vec![long],
        ..Piece::default()
    };
    graph.add(&piece).expect("a name");
    assert!(Graph::is_long(folder.path()));
    graph.fold(&|| false).expect("a fold");
    assert!(!Graph::is_long(folder.path()));
}

/// The writer waits for the lock of a folder that goes away under it. What it writes must not go
/// into the folder that nobody looks at any more as if all were well.
/// Windows moves no folder in which somebody holds a file open.
#[cfg(unix)]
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
