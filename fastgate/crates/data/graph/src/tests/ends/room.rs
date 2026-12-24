//! A disk without room, and one that fails.

use crate::format::disk::Touch;
use crate::log::Mark;
use crate::model::*;
use crate::tests::play::make::{self, end, outcome, print, starts};
use crate::tests::play::world::work;
use crate::{Folded, Graph, RunGraph, Trouble};
use std::cell::Cell;
use std::io;
use std::rc::Rc;

struct Room {
    folder: tempfile::TempDir,
    graph: Graph,
    name: Name,
    reads: NameSet,
}

/// Takes the hook away again, also when a test fails.
struct Hooked;

impl Drop for Hooked {
    fn drop(&mut self) {
        crate::tests::hook(None);
    }
}

/// From here on no file of this thread can grow.
fn fill_the_disk() -> Hooked {
    crate::tests::hook(Some(Box::new(|touch| match touch {
        Touch::Write(path, at, bytes) => {
            let len = std::fs::metadata(path)?.len();
            match at + bytes.len() as u64 > len {
                true => Err(io::ErrorKind::StorageFull.into()),
                false => Ok(()),
            }
        }
        _ => Ok(()),
    })));
    Hooked
}

impl Room {
    fn new() -> Self {
        let folder = crate::tests::folder();
        let mut graph = Graph::open(folder.path()).expect("a graph");
        let name = make::names(&mut graph, &["a"])[0];
        let reads = make::set(&mut graph, 1, &[name]);
        Self {
            folder,
            graph,
            name,
            reads,
        }
    }

    fn start(&mut self, n: u64) -> Attempt {
        let start = Start {
            work: work(n),
            name: self.name,
            scope: work(n),
            run: 1,
        };
        self.graph.add(&starts(&[start])).expect("a start").attempts[0]
    }

    fn judged(&mut self, attempt: Attempt, state: State) -> Added {
        let outcome = outcome(state, print("proof", 0), self.reads, 1);
        let added = self.graph.add(&end(attempt, How::Judged(outcome)));
        added.expect("an end")
    }

    fn answers(&self, n: u64) -> bool {
        let mut fresh = Graph::open(self.folder.path()).expect("the graph");
        let found = fresh.find(&[work(n)]).expect("an answer").remove(0);
        !found.expect("a known work").answers(None).is_empty()
    }

    /// Writes greens until the disk says no.
    fn use_up(&mut self) -> u64 {
        for n in 100.. {
            let attempt = self.start(n);
            if self.judged(attempt, State::Green).only_blocks {
                return n;
            }
        }
        unreachable!("a disk without an end")
    }
}

#[test]
fn a_full_disk_still_takes_what_ends_a_proof() {
    let mut room = Room::new();
    let old = room.start(0);
    room.judged(old, State::Green);
    assert!(room.answers(0));
    let full = fill_the_disk();
    let last = room.use_up();
    assert!(
        room.answers(last - 1),
        "it was written while there was room"
    );
    assert!(
        !room.answers(last),
        "its green was lost, and so it runs again"
    );
    let red = room.start(0);
    assert!(!room.answers(0), "it blocks while it runs");
    assert!(room.judged(red, State::Red).only_blocks);
    assert!(!room.answers(0), "the red is there");

    let before = std::fs::read_dir(room.folder.path())
        .expect("a folder")
        .count();
    let fold = room.graph.fold(&|| false);
    assert!(fold.is_err_and(|t| t.is_full()), "no room for a fold");
    let after = std::fs::read_dir(room.folder.path())
        .expect("a folder")
        .count();
    assert!(
        after <= before + 1,
        "the fold cleaned up after itself, but for its lock"
    );

    drop(full);
    let again = room.start(0);
    assert!(!room.judged(again, State::Green).only_blocks);
    assert!(room.answers(0));
    assert_eq!(room.graph.fold(&|| false).expect("a fold"), Folded::Done);
    assert!(room.answers(0));
}

#[test]
fn when_the_kept_room_is_used_up_too_the_caller_hears_of_it() {
    let mut room = Room::new();
    let _full = fill_the_disk();
    room.use_up();
    let start = |n| Start {
        work: work(n),
        name: room.name,
        scope: work(n),
        run: 1,
    };
    let refused = (0..10_000).find_map(|n| room.graph.add(&starts(&[start(n)])).err());
    assert!(matches!(refused, Some(Trouble::Full)), "{refused:?}");
}

#[test]
fn a_failed_sync_counts_only_after_all_was_written_again() {
    let mut room = Room::new();
    let failures = Rc::new(Cell::new(0));
    let (left, writes) = (Rc::clone(&failures), Rc::new(Cell::new(0)));
    let written = Rc::clone(&writes);
    let _hooked = Hooked;
    crate::tests::hook(Some(Box::new(move |touch| match touch {
        Touch::Sync(_) if left.get() > 0 => {
            left.set(left.get() - 1);
            Err(io::Error::other("the disk failed"))
        }
        Touch::Write(_, 0, bytes) => {
            written.set(bytes.len());
            Ok(())
        }
        _ => Ok(()),
    })));
    let first = room.start(0);
    failures.set(1);
    room.judged(first, State::Red);
    assert_eq!(writes.get() as u64, room.graph.log.end, "all of the log");

    let second = room.start(1);
    failures.set(2);
    let outcome = outcome(State::Red, print("proof", 0), room.reads, 1);
    let told = room.graph.add(&end(second, How::Judged(outcome)));
    assert!(matches!(told, Err(Trouble::Disk { .. })), "not confirmed");
    let known = |graph: &Graph| graph.log.mark(Mark::Synced).expect("a mark");
    assert!(known(&room.graph) < Some(room.graph.log.end));
    let third = room.start(2);
    room.judged(third, State::Red);
    assert_eq!(known(&room.graph), Some(room.graph.log.end));

    let fourth = room.start(3);
    room.judged(fourth, State::Green);
    assert!(
        known(&room.graph) < Some(room.graph.log.end),
        "a green waits for no disk"
    );
}
