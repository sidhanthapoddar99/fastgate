//! The builds that served several targets: where they stand, who waited for them, and what they add
//! to the end of the run.

use super::{Column, Graph, State, changed, cost, end, graph, names, node, record};
use crate::testing::graphs;

fn builds(graph: &Graph) -> Vec<&str> {
    let builds = graph.nodes.iter().filter(|n| n.column == Column::Builds);
    builds.map(|n| n.name.as_str()).collect()
}

fn waits(graph: &Graph) -> Vec<(&str, &str, u64)> {
    let waits = graph.waits.iter();
    let waits = waits.map(|wait| (wait.target.as_str(), wait.maker.as_str(), wait.ms));
    waits.collect()
}

#[test]
fn a_shared_build_stands_between_its_script_and_those_that_used_it() {
    let graph = graph(&graphs::two_of_one_build());
    assert_eq!(builds(&graph), ["api, web"]);
    let build = node(&graph, "api, web");
    assert_eq!((build.state, build.ms), (State::Passed, Some(16_000)));
    assert_eq!(names(&graph, &build.from), ["gen-types"]);
    let behind = |name: &str| {
        let node = node(&graph, name);
        let build = node.build.map(|at| graph.nodes[at].name.as_str());
        (build, node.ms, node.phases)
    };
    // The build has its own time beside it, so the times on one line add up.
    assert_eq!(behind("api-tests"), (Some("api, web"), Some(9_000), None));
    assert_eq!(behind("web-tests"), (Some("api, web"), Some(4_000), None));
    // A build that nobody else used is time of its target.
    let own = Some((2_000, 5_000));
    assert_eq!(behind("docs"), (None, Some(7_000), own));
}

#[test]
fn the_end_goes_through_the_build_that_held_the_last_target() {
    let run = graphs::two_of_one_build();
    let made = graph(&run);
    assert_eq!(end(&made), Some(("api-tests", Some("gen-types"))));
    let build = made.last.and_then(|last| last.build);
    assert_eq!(names(&made, &Vec::from_iter(build)), ["api, web"]);
    let said = "gen-types 3s, then the build of api and web 16s, then api-tests 9s";
    assert_eq!(made.chain.as_deref(), Some(said));
    // The build was there long before the last target asked for it.
    let late = graph(&changed(run, |run| {
        let docs = cost(run, "docs");
        (docs.start_ms, docs.end_ms) = (Some(25_000), Some(32_000));
    }));
    let last = late.last.expect("an end");
    assert_eq!((last.build, last.after), (None, None));
    assert_eq!(late.nodes[last.node].name, "docs");
}

#[test]
fn the_waits_for_a_build_of_another_stand_with_the_longest_first() {
    let run = graphs::three_builds();
    let graph = graph(&run);
    let waits = waits(&graph);
    assert_eq!(waits[0], ("core-http", "core-api", 41_000));
    assert!(waits.is_sorted_by(|one, next| one.2 >= next.2), "{waits:?}");
    // Two of eight are not waits: no time at all is none, and neither is what a target built itself.
    assert_eq!(waits.len(), 7, "{waits:?}");
}

#[test]
fn a_run_that_kept_no_builds_shows_none() {
    let old = changed(graphs::two_of_one_build(), |run| record(run).builds = None);
    let graph = graph(&old);
    assert_eq!(builds(&graph), [""; 0]);
    assert!(!graph.knows_builds);
    assert_eq!((graph.waits.len(), graph.chain.as_deref()), (0, None));
    let times = ["api-tests", "web-tests"].map(|name| node(&graph, name).ms);
    assert_eq!(times, [Some(25_000), Some(18_000)], "its whole time");
}
