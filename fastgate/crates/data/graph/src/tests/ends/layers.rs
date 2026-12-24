//! A graph that is too large to be written anew at once.

use super::anew::result;
use crate::format::disk::Touch;
use crate::tests::play::make::{names, print};
use crate::tests::{before_read, folder, hook};
use crate::{Answer, Folded, Graph, NewSnapshot, Piece, RunGraph, Trouble, Worktree};
use std::cell::Cell;
use std::rc::Rc;

/// What is more than one large file and its news take here.
const MUCH: usize = 256 << 10;
const RESULTS: u64 = 500;

/// A fold whose time grows with the graph would be broken off each time from some size on. Then the
/// log is never folded again, and each start reads all of it.
#[test]
fn a_fold_writes_no_more_when_the_graph_is_larger() {
    let folder = folder();
    let mut graph = Graph::open(folder.path()).expect("a graph");
    let written = Rc::new(Cell::new(0));
    let heard = Rc::clone(&written);
    hook(Some(Box::new(move |touch| {
        if let Touch::Write(path, _, bytes) = touch
            && path.extension().is_some_and(|kind| kind == "pack")
        {
            heard.set(heard.get() + bytes.len());
        }
        Ok(())
    })));
    let mut most = 0;
    for n in 0..RESULTS {
        result(&mut graph, n);
        if n % 10 == 9 {
            written.set(0);
            assert_eq!(graph.fold(&|| false).expect("a fold"), Folded::Done);
            most = most.max(written.get());
        }
    }
    hook(None);
    let size = Graph::size(folder.path()) as usize;
    assert!(size > 4 * MUCH, "{size} bytes are no large graph");
    assert!(most < MUCH, "a fold wrote {most} of {size} bytes");
    let packed = || {
        let files = std::fs::read_dir(folder.path()).expect("a folder");
        let paths = files.map(|file| file.expect("a file").path());
        paths.filter(|path| path.extension().is_some_and(|kind| kind == "pack"))
    };
    assert_eq!(packed().count(), graph.packs.len(), "no old file is left");
    // Each result is still there, for who has the graph open and for who opens it.
    let mut fresh = Graph::open(folder.path()).expect("the graph");
    for graph in [&mut graph, &mut fresh] {
        for n in 0..RESULTS {
            let known = graph.find(&[print("work", n)]).expect("an answer");
            let proofs = &known[0].as_ref().expect("a known work").proofs;
            assert_eq!(proofs[0].outcome.run, n);
            let (_, detail) = proofs[0].outcome.details[0];
            let (_, bytes) = graph.detail(detail).expect("a detail");
            assert_eq!(bytes[..8], n.to_le_bytes());
        }
    }
    // Without one of its files nobody can say what it held.
    std::fs::remove_file(packed().min().expect("the oldest")).expect("a file that goes");
    let opened = Graph::open(folder.path());
    assert!(matches!(opened, Err(Trouble::Spoiled { .. })));
}

/// Agents make a new worktree for each task, and each run asks for its own.
#[test]
fn a_worktree_is_found_with_a_few_reads_however_many_there_are() {
    const FEW: u64 = 2_000;
    // The head of the log, and of each packed file its head, its tables and one block.
    const READS: usize = 10;
    let folder = folder();
    let mut graph = Graph::open(folder.path()).expect("a graph");
    let used = names(&mut graph, &["one", "two", "three"]);
    let snapshot = Piece {
        snapshots: vec![NewSnapshot {
            parent: None,
            files: Vec::new(),
        }],
        ..Piece::default()
    };
    let snapshot = graph.add(&snapshot).expect("a list").snapshots[0];
    let worktree = |n| Worktree {
        path: print("path", n),
        snapshot,
        used: used.iter().map(|name| (*name, print("work", n))).collect(),
    };
    for all in [0..FEW, FEW..8 * FEW] {
        let worktrees = all.map(worktree).collect();
        let piece = Piece {
            worktrees,
            ..Piece::default()
        };
        graph.add(&piece).expect("worktrees");
        assert_eq!(graph.fold(&|| false).expect("a fold"), Folded::Done);
        let reads = |ask: &dyn Fn(&mut Graph) -> Answer<()>| {
            let there = |number| {
                let mut graph = Graph::open(folder.path()).expect("the graph");
                let (answer, there) = before_read(number, Box::new(|| {}), || ask(&mut graph));
                answer.expect("an answer");
                there
            };
            (0..).find(|number| !there(*number)).expect("an end")
        };
        let one = reads(&|graph| {
            let found = graph.worktree(print("path", 7))?;
            assert_eq!(found, Some(worktree(7)));
            Ok(())
        });
        let every = reads(&|graph| graph.worktrees().map(drop));
        assert!(one <= READS, "{one} reads for one, {every} for all");
        assert!(every > 5 * READS, "{every} reads for all are few");
    }
}
