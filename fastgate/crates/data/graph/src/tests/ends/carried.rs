//! What a graph that is begun anew takes over from the one before.

use super::anew::{begun, list, result, stands_on};
use crate::model::*;
use crate::tests::play::make::{self, end, name, outcome, print, starts};
use crate::{Graph, RunGraph};
use std::path::Path;

/// Begins `work` of the target `name` in a scope of its own.
fn start(graph: &mut Graph, name: Name, work: u64) -> Attempt {
    let start = Start {
        work: print("work", work),
        name,
        scope: print("scope", work),
        run: work,
    };
    let added = graph.add(&starts(&[start]));
    added.expect("a start").attempts[0]
}

/// A target with a green that rests on everything a result can rest on. Its worktree is `tree`, where
/// `file` has the content `tree`.
fn full(graph: &mut Graph, target: &str, tree: u64) -> Outcome {
    // Names that nothing needs any more, so no number stays as it was.
    make::names(graph, &[&format!("old {target}")]);
    let names = make::names(graph, &[target, "file", "made"]);
    let reads = make::set(graph, 10 * tree, &names[1..2]);
    let found = make::set(graph, 10 * tree + 1, &names[1..]);
    let detail = NewDetail {
        print: print("detail", tree),
        version: 3,
        bytes: target.as_bytes().to_vec(),
    };
    let piece = Piece {
        details: vec![detail],
        ..Piece::default()
    };
    let details = graph.add(&piece).expect("a detail").details;
    let attempt = start(graph, names[0], tree);
    let green = Outcome {
        asked: print("asked", tree),
        found: Some(Found {
            names: found,
            complete: true,
        }),
        tied: print("tied", tree),
        made: vec![(names[2], print("text", tree))],
        details: vec![(7, details[0])],
        ..outcome(State::Green, print("proof", tree), reads, tree)
    };
    let ended = end(attempt, How::Judged(green.clone()));
    graph.add(&ended).expect("an end");
    let files = list(graph, &names[1..2], tree);
    stands_on(graph, tree, files, &[(names[0], print("work", tree))]);
    green
}

/// All that `outcome` says, without a number.
fn told(graph: &mut Graph, outcome: &Outcome) -> String {
    let text = |graph: &mut Graph, name| {
        let (kind, text) = graph.text(name).expect("a name");
        format!("{kind} {}", String::from_utf8(text).expect("text"))
    };
    let mut told = vec![format!(
        "{:?} {:?} {:?} {:?} {} {}",
        outcome.proof, outcome.asked, outcome.tied, outcome.state, outcome.run, outcome.at
    )];
    let found = outcome.found.expect("what it found");
    told.push(found.complete.to_string());
    for set in [outcome.reads, found.names] {
        let entries = graph.entries(set).expect("a set");
        let mut names: Vec<String> = entries
            .iter()
            .map(|entry| format!("{} {}", entry.role, text(graph, entry.name)))
            .collect();
        names.sort();
        told.push(names.join(", "));
    }
    for (name, content) in &outcome.made {
        told.push(format!("{} {content:?}", text(graph, *name)));
    }
    for (says, detail) in &outcome.details {
        let detail = graph.detail(*detail).expect("a detail");
        told.push(format!("{says} {detail:?}"));
    }
    told.join("\n")
}

fn answers(graph: &mut Graph, work: u64) -> Vec<Proof> {
    let known = graph.find(&[print("work", work)]).expect("an answer");
    known[0]
        .as_ref()
        .map_or(Vec::new(), |work| work.answers(None).to_vec())
}

fn open(folder: &Path) -> Graph {
    Graph::open(folder).expect("a graph")
}

#[test]
fn a_result_says_the_same_in_the_new_graph_and_its_worktree_has_its_files() {
    for folded in [false, true] {
        let folder = tempfile::tempdir().expect("a folder");
        let mut graph = open(folder.path());
        let greens = ["one", "two"].map(|target| match target {
            "one" => full(&mut graph, target, 1),
            _ => full(&mut graph, target, 2),
        });
        let before = greens.map(|green| told(&mut graph, &green));
        if folded {
            graph.fold(&|| false).expect("a fold");
        }
        let _ = begun(graph);
        // Another process reads it too.
        let mut new = open(folder.path());
        for (tree, before) in (1..).zip(before) {
            let after = answers(&mut new, tree);
            assert_eq!(after.len(), 1);
            assert_eq!(told(&mut new, &after[0].outcome), before);
            let worktree = new.worktree(print("tree", tree)).expect("an answer");
            let worktree = worktree.expect("the worktree");
            let files = new.contents(worktree.snapshot).expect("its files");
            assert_eq!(files.len(), 1);
            let file = new.text(files[0].0).expect("a name");
            assert_eq!(
                (file.1.as_slice(), files[0].1),
                (&b"file"[..], print("text", tree))
            );
            assert_eq!(worktree.used[0].1, print("work", tree));
            // A failure after it counts as ever.
            new.add(&make::red(print("scope", tree))).expect("a red");
            assert_eq!(answers(&mut new, tree), []);
        }
    }
}

/// Each of these would be a green that nothing speaks against any more, if it went over.
#[test]
fn a_result_that_does_not_count_or_may_soon_not_count_stays_behind() {
    type Speaks = fn(&mut Graph, Name);
    let against: [(&str, Speaks); 3] = [
        ("a failure", |graph, _| {
            graph.add(&make::red(print("scope", 1))).expect("a red");
        }),
        ("a run that goes on", |graph, name| {
            start(graph, name, 1);
        }),
        ("a withdrawal", |graph, name| {
            let piece = Piece {
                withdrawn: vec![name],
                ..Piece::default()
            };
            graph.add(&piece).expect("a withdrawal");
        }),
    ];
    for (what, speak) in against {
        let folder = tempfile::tempdir().expect("a folder");
        let mut graph = open(folder.path());
        full(&mut graph, "one", 1);
        full(&mut graph, "two", 2);
        // Another process writes it, and the one that begins the graph anew has not read it yet.
        let mut other = open(folder.path());
        let target = other.numbers(&[name(1, "one").print]).expect("a number");
        speak(&mut other, target[0].expect("the target"));
        let mut new = begun(graph);
        assert_eq!(answers(&mut new, 1), [], "{what}");
        assert_eq!(answers(&mut new, 2).len(), 1, "{what} of another target");
    }
}

/// The attempts of a run that is gone would stay open for ever, and nobody could answer again.
#[test]
fn nothing_is_open_in_the_new_graph() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut graph = open(folder.path());
    result(&mut graph, 1);
    let mut new = begun(graph);
    let known = new.find(&[print("work", 1)]).expect("an answer");
    let known = known[0].as_ref().expect("the work");
    assert_eq!((known.open.len(), known.proofs.len()), (0, 1));
    assert_eq!(known.proofs[0].started, known.proofs[0].seq);
}
