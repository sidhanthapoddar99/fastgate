//! Results that something ended which nobody told the graph.

use super::asked::{proved, unproved};
use super::*;
use fastgate_graph::{How, Piece, Start};
use std::time::Duration;

#[test]
fn a_result_older_than_any_pass_does_not_answer() {
    const DAY: Duration = Duration::from_hours(24);
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    let known = case.known("one").expect("the work");
    let outcome = known.proofs[0].outcome.clone();
    let mut graph = Graph::open(&case.graph).expect("the graph");
    let (work, _) = case.work("one");
    for (days, answers) in [(31, false), (29, true)] {
        let name = known.name;
        graph
            .add(&Piece {
                withdrawn: vec![name],
                ..Piece::default()
            })
            .unwrap();
        let start = Start {
            work: work.print,
            name,
            scope: work.scope.print,
            run: 1,
        };
        let start = Piece {
            starts: vec![start],
            ..Piece::default()
        };
        let attempt = graph.add(&start).unwrap().attempts[0];
        let mut old = outcome.clone();
        old.at -= u64::try_from((DAY * days).as_millis()).unwrap();
        let how = How::Judged(old);
        graph
            .add(&Piece {
                ends: vec![fastgate_graph::End { attempt, how }],
                ..Piece::default()
            })
            .unwrap();
        let reply = case.reply(case.question("one"));
        match answers {
            true => drop(proved(reply)),
            false => assert_eq!(
                reply.unwrap_err(),
                unproved("its result is over 30 days old")
            ),
        }
    }
}
