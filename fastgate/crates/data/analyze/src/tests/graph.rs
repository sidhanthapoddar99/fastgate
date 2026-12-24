//! What the run graph would have done beside the passes, and which of its greens were red.

use super::*;
use crate::{Graph, Results, Runs, Time, graph};
use fastgate_analytics::commands::{Added, Alike, Beside, GraphBeside};
use std::collections::BTreeMap;

fn beside(target: &str, result: &str, ran: Option<u64>) -> Beside {
    Beside {
        kind: "test".into(),
        target: target.into(),
        result: result.into(),
        ran: ran.is_some(),
        why: Some(format!("why {result}")),
        time: ran.map(secs),
        core: ran.map(|n| secs(2 * n)),
        ..Beside::default()
    }
}

fn ended(target: &str, result: &str, ended: &str) -> Beside {
    Beside {
        origin: Some("1".into()),
        ended: Some(ended.into()),
        ..beside(target, result, Some(10))
    }
}

/// So many in one run, half of whose processor times nobody measured, each of ten seconds.
fn alike(kind: &str, result: &str, ran: bool, times: u64) -> Alike {
    let added = |times| Added {
        known: secs(10 * times),
        times,
    };
    Alike {
        kind: kind.into(),
        result: result.into(),
        ran,
        why: (result == Beside::NOT_COMPARED).then(|| "chosen cases".into()),
        times,
        time: added(times),
        core: added(times / 2),
    }
}

fn answer(runs: &[Command], said: &[(&str, GraphBeside)], top: usize) -> Graph {
    let said: BTreeMap<_, _> = (said.iter())
        .map(|(id, of)| ((*id).to_owned(), of.clone()))
        .collect();
    graph(&runs.iter().collect::<Vec<_>>(), &said, top)
}

fn told(runs: Runs) -> (usize, Option<u64>, u64) {
    let time = |time: Time| time.total().map(|time| time.as_secs());
    (runs.times, time(runs.time), runs.core.unknown())
}

fn all(results: &Results) -> [usize; 5] {
    [
        results.both_reuse.times,
        results.both_run.times,
        results.only_passes_reuse.times,
        results.only_graph_reuses.times,
        results.not_compared.times,
    ]
}

/// Two runs that say something of the graph, and what each says.
fn said() -> [(&'static str, GraphBeside); 2] {
    let first = GraphBeside {
        alone: vec![
            beside("slow", Beside::ONLY_PASSES_REUSE, None),
            ended("quick", Beside::ONLY_GRAPH_REUSES, Beside::SAME),
        ],
        alike: vec![
            alike("test", Beside::BOTH_RUN, true, 4),
            alike("lint", Beside::BOTH_REUSE, false, 2),
            alike("test", Beside::NOT_COMPARED, true, 3),
            alike("test", Beside::NOT_COMPARED, false, 1),
        ],
    };
    let second = GraphBeside {
        alone: vec![
            ended("quick", Beside::ONLY_GRAPH_REUSES, Beside::WRONG_GREEN),
            ended("sampled", Beside::BOTH_REUSE, Beside::RED),
        ],
        alike: Vec::new(),
    };
    [("1", first), ("2", second)]
}

#[test]
fn each_answer_counts_once_with_its_time_for_all_and_for_each_kind() {
    let mut failed_early = run("4", 4);
    failed_early.targets.clear();
    let runs = [run("1", 1), run("2", 2), run("3", 3), failed_early];
    let graph = answer(&runs, &said(), 9);
    assert_eq!((graph.runs, graph.unstated), (2, 1), "one did nothing");
    assert_eq!(all(&graph.results), [3, 4, 1, 2, 4]);
    assert_eq!(told(graph.results.both_run), (4, Some(40), 2));
    assert_eq!(told(graph.results.only_passes_reuse), (1, None, 1));
    let kinds: Vec<_> = (graph.kinds.iter())
        .map(|of| (of.kind.as_str(), all(&of.results)))
        .collect();
    let known = [("lint", [2, 0, 0, 0, 0]), ("test", [1, 4, 1, 2, 4])];
    assert_eq!(kinds, known);
}

#[test]
fn only_what_started_is_measured_against_and_no_red_counts_as_avoided() {
    let graph = answer(&[run("1", 1), run("2", 2)], &said(), 9);
    assert_eq!(told(graph.started.all), (10, Some(100), 4));
    assert_eq!(told(graph.started.compared), (7, Some(70), 2));
    assert_eq!(told(graph.avoided), (1, Some(10), 0));
    let ended: Vec<_> = (graph.ended.iter())
        .map(|of| (of.ended.as_str(), of.ran.times))
        .collect();
    let known = [
        (Beside::SAME, 1),
        (Beside::RED, 1),
        (Beside::WRONG_GREEN, 1),
    ];
    assert_eq!(ended, known);
}

#[test]
fn every_red_over_a_green_of_the_graph_is_named_however_short_the_lists_are() {
    let mut lint = ended("ruff", Beside::ONLY_GRAPH_REUSES, Beside::RED);
    lint.kind = "lint".into();
    lint.part = Some("one".into());
    lint.origin = Some("elsewhere".into());
    let mut said = said();
    said[1].1.alone.push(lint);
    let mut second = run("2", 2);
    second.units = vec![unit("ruff", Some(3), None)];
    let graph = answer(&[run("1", 1), second], &said, 1);
    assert_eq!((graph.reasons.len(), graph.reasons_in_all), (1, 3));
    assert_eq!(graph.reasons[0].why.as_deref(), Some("chosen cases"));
    assert_eq!(told(graph.reasons[0].ran).0, 4);
    let red: Vec<_> = (graph.red.iter())
        .map(|of| {
            let origin = of.origin_short_id.as_deref();
            (
                of.target.as_str(),
                of.wrong_green,
                of.only_graph,
                of.only_warnings,
                origin,
            )
        })
        .collect();
    let known = [
        ("quick", true, true, false, Some("short-1")),
        ("sampled", false, false, false, Some("short-1")),
        ("ruff", false, true, true, None),
    ];
    assert_eq!(red, known);
    assert_eq!(graph.red[2].origin.as_deref(), Some("elsewhere"));
    assert_eq!(graph.red[2].part.as_deref(), Some("one"));
    assert_eq!(graph.red[0].run.run_id, "2");
    let why = format!("why {}", Beside::ONLY_GRAPH_REUSES);
    assert_eq!(graph.red[0].why, Some(why));
}

#[test]
fn a_word_that_nobody_knows_yet_is_not_compared() {
    let of = GraphBeside {
        alone: Vec::new(),
        alike: vec![alike("test", "a word of tomorrow", false, 2)],
    };
    let graph = answer(&[run("1", 1)], &[("1", of)], 9);
    assert_eq!(all(&graph.results), [0, 0, 0, 0, 2]);
}
