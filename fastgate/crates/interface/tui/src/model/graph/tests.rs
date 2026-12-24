//! What a run's record comes to as a graph, and what of it stays unsaid.

use super::{Column, Graph, Node, Source, State, of_doing, of_run};
use crate::app::opened::targets_of;
use crate::testing::{NOW, graphs};
use fastgate_base::progress;
use fastgate_status::{CommandRun, RunGraph, Running, TargetCost, outcome};

mod builds;

fn graph(run: &CommandRun) -> Graph {
    of_run(run, &targets_of(run)).expect("the run says what its targets needed")
}

fn changed(mut run: CommandRun, change: impl FnOnce(&mut CommandRun)) -> CommandRun {
    change(&mut run);
    run
}

fn live(run: &Running) -> Graph {
    let targets = run.targets.as_deref().expect("its targets");
    of_doing(targets, &run.steps, NOW as u64)
}

fn at(graph: &Graph, name: &str) -> usize {
    let found = graph.nodes.iter().position(|node| node.name == name);
    found.unwrap_or_else(|| panic!("no {name} in {:#?}", graph.nodes))
}

fn node<'a>(graph: &'a Graph, name: &str) -> &'a Node {
    &graph.nodes[at(graph, name)]
}

fn names<'a>(graph: &'a Graph, places: &[usize]) -> Vec<&'a str> {
    let nodes = places.iter().map(|at| graph.nodes[*at].name.as_str());
    nodes.collect()
}

/// The end of the run: what ended last, and the script that let it start.
fn end(graph: &Graph) -> Option<(&str, Option<&str>)> {
    let name = |at: usize| graph.nodes[at].name.as_str();
    graph
        .last
        .map(|last| (name(last.node), last.after.map(name)))
}

fn cost<'a>(run: &'a mut CommandRun, name: &str) -> &'a mut TargetCost {
    let found = run.targets.iter_mut().find(|cost| cost.target == name);
    found.expect("the target ran")
}

fn record(run: &mut CommandRun) -> &mut RunGraph {
    run.graph.as_mut().expect("its record")
}

/// The units of a gate's lint, typecheck and check rungs are no tests.
#[test]
fn a_running_gate_has_its_units_among_the_checks() {
    let mut run = graphs::thirteen_now(false);
    let targets = run.targets.as_mut().expect("its targets");
    let test = targets[0].name.clone();
    let unit = progress::Target {
        rung: Some("lint".into()),
        ..targets[0].clone()
    };
    targets.push(unit);
    let graph = live(&run);
    let unit = format!("lint {test}");
    let columns = [&test, &unit].map(|name| node(&graph, name).column);
    assert_eq!(columns, [Column::Tests, Column::Checks]);
}

#[test]
fn a_run_that_recorded_nothing_has_no_graph() {
    let old = changed(graphs::thirteen(false), |run| run.graph = None);
    assert_eq!(of_run(&old, &targets_of(&old)), None);
}

#[test]
fn every_target_stands_behind_the_scripts_it_needs() {
    let graph = graph(&graphs::thirteen(false));
    let scripts = graph.nodes.iter().filter(|n| n.column == Column::Scripts);
    let scripts: Vec<&str> = scripts.map(|n| n.name.as_str()).collect();
    assert_eq!(scripts, ["gen-types", "ui-bundle"]);
    assert_eq!(graph.nodes.len(), 2 + 9 + 4);
    let from = |name: &str| names(&graph, &node(&graph, name).from);
    assert_eq!(from("api"), ["gen-types"]);
    assert_eq!(from("contract"), ["gen-types", "ui-bundle"]);
    assert_eq!(from("vector"), [""; 0]);
    let api = node(&graph, "api");
    assert_eq!(
        (api.state, api.says.as_str()),
        (State::Passed, "1,208 passed")
    );
    assert_eq!(api.ms, Some(47_000));
    let web = node(&graph, "web");
    assert_eq!((web.state, web.ms), (State::Reused, None));
}

#[test]
fn the_script_before_the_last_target_is_named_only_where_it_alone_held_it() {
    let end_of = |change: fn(&mut CommandRun)| {
        let graph = graph(&changed(graphs::thirteen(false), change));
        end(&graph).map(|(last, after)| (last.to_owned(), after.map(str::to_owned)))
    };
    let browser = |after: Option<&str>| Some(("browser".to_owned(), after.map(str::to_owned)));
    assert_eq!(end_of(|_| ()), browser(Some("ui-bundle")));
    // It began seconds after its script, so threads or memory may have held it too.
    let late = end_of(|run| {
        let browser = cost(run, "browser");
        browser.start_ms = browser.start_ms.map(|ms| ms + 5_000);
    });
    assert_eq!(late, browser(None));
    // Something else ended in between, and may have made the room for it.
    let between = end_of(|run| {
        cost(run, "browser").start_ms = Some(21_400);
        cost(run, "docs").end_ms = Some(21_200);
    });
    assert_eq!(between, browser(None));
    // Nobody recorded when the script ran.
    let unknown = end_of(|run| {
        for script in &mut record(run).scripts {
            script.start_ms = None;
        }
    });
    assert_eq!(unknown, browser(None));
}

#[test]
fn a_script_that_fails_names_what_it_blocked() {
    let graph = graph(&graphs::thirteen(true));
    let script = node(&graph, "ui-bundle");
    assert_eq!(script.state, State::Failed);
    let mut blocked = names(&graph, &script.blocked);
    blocked.sort_unstable();
    assert_eq!(blocked, ["browser", "contract", "visual"]);
    for name in blocked {
        let node = node(&graph, name);
        assert_eq!((node.state, node.ms), (State::NotRun, None));
        assert_eq!(node.says, "blocked by ui-bundle");
        assert_eq!(
            node.why.as_deref(),
            Some("ui-bundle, which it needs, failed")
        );
    }
    assert_eq!(end(&graph), Some(("api", Some("gen-types"))));
    assert!(graph.outside.is_empty(), "{:?}", graph.outside);
}

#[test]
fn what_never_started_names_the_first_that_was_red() {
    let red = graph(&graphs::hundred(true));
    let first = node(&red, "crate-40");
    assert_eq!(
        (first.state, first.says.as_str()),
        (State::Failed, "2 of 40 failed")
    );
    // Nothing needs a test, so it blocks nothing.
    assert_eq!((first.blocked.len(), first.after.len()), (0, 12));
    let never = node(&red, "crate-99");
    assert_eq!(never.state, State::NotRun);
    let why = "not started once crate-40 had failed";
    assert_eq!(never.why.as_deref(), Some(why));
    assert_eq!(never.says, "not started after crate-40");
    // One that was red later is not the cause, though it stands first in the run's order.
    let two = graph(&changed(graphs::hundred(true), |run| {
        run.targets[3].status = outcome::FAILED.into();
        run.targets[3].end_ms = Some(300_000);
    }));
    assert_eq!(node(&two, "crate-40").after.len(), 12);
    assert!(node(&two, "crate-03").after.is_empty());
}

#[test]
fn a_stopped_run_has_no_end_and_blames_no_target() {
    let stopped = graph(&changed(graphs::thirteen(false), |run| {
        run.result = outcome::INTERRUPTED.into();
        cost(run, "browser").status = outcome::INTERRUPTED.into();
        run.targets.retain(|cost| cost.target != "visual");
        record(run).scripts.pop();
    }));
    assert_eq!(stopped.last, None);
    assert_eq!(node(&stopped, "browser").state, State::Stopped);
    let visual = node(&stopped, "visual");
    assert_eq!(visual.state, State::NotRun);
    let why = "the run was stopped before it ended";
    assert_eq!(visual.why.as_deref(), Some(why));
    // Nobody knows how far the script came that the record does not hold.
    assert_eq!(node(&stopped, "ui-bundle").state, State::Unknown);
}

#[test]
fn what_nobody_recorded_is_never_drawn_as_known() {
    let some = graph(&changed(graphs::thirteen(false), |run| {
        record(run).targets.retain(|t| t.target != "api");
        cost(run, "parser").status = "a word of a later version".into();
        cost(run, "docs").status = outcome::NO_TESTS.into();
    }));
    let api = node(&some, "api");
    assert_eq!((&api.needs, api.from.len()), (&None, 0));
    // It says that it needs none, which is not the same.
    assert_eq!(node(&some, "vector").needs, Some(Vec::new()));
    assert_eq!(node(&some, "parser").state, State::Unknown);
    assert_eq!(node(&some, "docs").state, State::NotRun);
    // A script that a target needs, and that never ran in a run that came to its end.
    let gone = graph(&changed(graphs::thirteen(false), |run| {
        record(run).scripts.remove(1);
    }));
    assert_eq!(node(&gone, "ui-bundle").state, State::NotRun);
    assert_eq!(names(&gone, &node(&gone, "browser").from), ["ui-bundle"]);
    assert_eq!(
        names(&gone, &node(&gone, "contract").from),
        ["gen-types", "ui-bundle"]
    );
}

#[test]
fn what_failed_outside_every_target_is_said() {
    let whole = graph(&changed(graphs::thirteen(false), |run| {
        run.result = outcome::FAILED.into();
    }));
    assert_eq!(whole.outside, ["fastgate run"]);
    let red = graphs::thirteen(true).failures.remove(0);
    let named = |name: &'static str| {
        let mut failure = red.clone();
        failure.target = name.into();
        graph(&changed(graphs::thirteen(true), |run| {
            run.failures.push(failure);
        }))
    };
    assert_eq!(named("coverage").outside, ["coverage"]);
    // A failure under the name of a script is that script's.
    let script = named("ui-bundle");
    assert!(script.outside.is_empty(), "{:?}", script.outside);
    assert!(matches!(
        node(&script, "ui-bundle").source,
        Source::Target(_)
    ));
}

#[test]
fn a_step_of_a_gate_is_one_node_with_its_checks() {
    let graph = graph(&graphs::checked());
    let lint = node(&graph, "lint");
    assert_eq!(
        (lint.column, lint.says.as_str()),
        (Column::Checks, "3 checks")
    );
    assert_eq!(lint.units.len(), 3);
    assert_eq!(
        names(&graph, &lint.from),
        ["fetch-rules"],
        "not that of the tests"
    );
    // Every check of the type checks was answered by a pass, so no target ran for them.
    let types = node(&graph, "typecheck");
    assert_eq!((types.column, types.state), (Column::Checks, State::Reused));
    assert_eq!(graph.folder_wait_ms, Some(4_000));
}

#[test]
fn a_run_that_goes_on_says_what_waits_for_what() {
    let graph = live(&graphs::thirteen_now(false));
    assert!(graph.goes_on && graph.last.is_none());
    let state = |name: &str| node(&graph, name).state;
    assert_eq!(state("gen-types"), State::Passed);
    assert_eq!(state("ui-bundle"), State::Running);
    assert_eq!(state("api"), State::Running);
    assert_eq!(state("clients"), State::Building);
    assert_eq!(state("db-migrations"), State::Ready);
    assert_eq!(state("docs"), State::Passed);
    assert_eq!(state("web"), State::Reused);
    let contract = node(&graph, "contract");
    assert_eq!(contract.state, State::Waiting);
    // Its other script is done.
    assert_eq!(contract.why.as_deref(), Some("it waits for ui-bundle"));
    // The run's files do not tell these two apart, so the picture does not either.
    assert_eq!(node(&graph, "vector").needs, None);
}

#[test]
fn a_running_run_names_what_a_red_one_blocked() {
    let red = live(&graphs::hundred_now(true));
    let first = node(&red, "crate-07");
    assert_eq!((first.state, first.after.len()), (State::Failed, 60));
    assert_eq!(node(&red, "crate-70").says, "not started after crate-07");
    // A script that fails blocks what needs it before all else.
    let mut run = graphs::thirteen_now(true);
    run.steps[1].state = progress::State::Failed;
    run.steps[1].ended_ms = Some(NOW as u64);
    for target in run.targets.iter_mut().flatten() {
        if target.state == progress::State::Queued {
            target.state = progress::State::NotRun;
        }
    }
    let both = live(&run);
    assert_eq!(node(&both, "browser").says, "blocked by ui-bundle");
    assert_eq!(
        node(&both, "db-migrations").says,
        "not started after parser"
    );
}
