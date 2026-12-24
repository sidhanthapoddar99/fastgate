//! What a node says of itself under the mouse: all that the time line says of it, and what it
//! needed, what needs it and what it kept from its end.

use super::On;
use super::label;
use crate::app::opened::OpenTarget;
use crate::cx::Cx;
use crate::fmt;
use crate::model::graph::{Column, Graph, Node, Source, State};
use crate::pages::ran::{self, some};
use crate::pages::said::Tip;
use fastgate_base::progress::Target;
use fastgate_base::wait_for::WaitFor;
use fastgate_status::CommandRun;

/// The record that a graph was made from.
pub(crate) enum Subject<'a> {
    /// A run that ended, and its targets by start time.
    Ended(&'a CommandRun, &'a [OpenTarget<'a>]),
    /// One that goes on, at this moment on the clock of its targets.
    Doing(&'a [Target], u64),
}

pub(crate) fn tip(cx: &Cx<'_>, (graph, of): (&Graph, &Subject<'_>), on: &On) -> Tip {
    match on {
        On::Node(at) => node(cx, graph, of, *at),
        On::Fold { nodes, .. } => fold(graph, nodes),
    }
}

fn node(cx: &Cx<'_>, graph: &Graph, of: &Subject<'_>, at: usize) -> Tip {
    let node = &graph.nodes[at];
    let tip = known(cx, node, of);
    let tip = match (of, node.column) {
        (Subject::Ended(run, _), Column::Scripts) => ran_script(tip, run, at),
        _ => tip,
    };
    let names = |nodes: &[usize]| {
        let names: Vec<&str> = nodes
            .iter()
            .map(|at| graph.nodes[*at].name.as_str())
            .collect();
        (!names.is_empty()).then(|| some(&names))
    };
    let tip = match node.column {
        Column::Scripts => {
            let by: Vec<usize> = graph.needing(at).collect();
            tip.fact("Needed by", names(&by).unwrap_or_else(|| "nothing".into()))
        }
        _ => {
            let build = match (of, node.build.map(|at| graph.nodes[at].source)) {
                (Subject::Ended(run, _), Some(Source::Build(at))) => tested(run, at, &node.name),
                _ => None,
            };
            tip.maybe("Build", build).fact("Needs", needs(graph, node))
        }
    };
    let last = graph.last.and_then(|last| match () {
        () if last.node == at => Some("the run could not end before it"),
        () if last.build == Some(at) => Some("what ended last had to wait for it"),
        () if last.after == Some(at) => Some("what ended last started once it was done"),
        () => None,
    });
    tip.maybe("Why", node.why.clone())
        .maybe("Checks", checks(node))
        .maybe("Blocked", names(&node.blocked))
        .maybe(
            "After it",
            names(&node.after).map(|names| format!("not finished: {names}")),
        )
        .maybe("The end", last.map(str::to_owned))
}

/// What the record says of it, as the time line does.
fn known(cx: &Cx<'_>, node: &Node, of: &Subject<'_>) -> Tip {
    match (of, node.source) {
        (Subject::Ended(_, targets), Source::Target(at)) => {
            match targets.get(at).and_then(|target| target.cost) {
                Some(cost) => ran::target(cx, cost).maybe("Ran because", cost.why_ran.clone()),
                None => ran::never_started(&node.name),
            }
        }
        (Subject::Ended(run, _), Source::Reused(at)) if at < run.reused.len() => {
            ran::reused(&run.reused[at])
        }
        (Subject::Ended(run, _), Source::Build(at)) => {
            ran::shared_build(run, at).unwrap_or_else(|| Tip::new(node.name.clone()))
        }
        (Subject::Doing(targets, now_ms), Source::Target(at)) if at < targets.len() => {
            ran::doing_tip(&targets[at], *now_ms)
        }
        _ => {
            let (sign, word, _) = node.state.look();
            let time = node.ms.map(fmt::took);
            let name = match node.state {
                State::Running => "So far",
                _ => "Took",
            };
            Tip::new(format!("{sign} {} {word}", node.name)).maybe(name, time)
        }
    }
}

/// Which shared build the target `name` took its tests from.
fn tested(run: &CommandRun, at: usize, name: &str) -> Option<String> {
    let build = run.graph.as_ref()?.builds.as_ref()?.get(at)?;
    let title = build.title();
    Some(match build.made_by == name {
        true => format!("{title}, which other targets used too"),
        false => format!("{title}, which {} made", build.made_by),
    })
}

/// What only the record of a script says.
fn ran_script(tip: Tip, run: &CommandRun, at: usize) -> Tip {
    let scripts = run.graph.as_ref().map(|graph| graph.scripts.as_slice());
    let Some(script) = scripts.and_then(|scripts| scripts.get(at)) else {
        return tip;
    };
    let into = |ms| format!("{} into the run", fmt::took(ms));
    let waited = script.waited_ms.filter(|ms| *ms > 0);
    let waited = waited.map(|ms| format!("{} {}", fmt::took(ms), WaitFor::Room.text()));
    tip.maybe("Started", script.start_ms.map(into))
        .maybe("Waited", waited)
}

fn needs(graph: &Graph, node: &Node) -> String {
    match node.needs.as_deref() {
        // A running run names none both where there is none and where it does not say it.
        None if graph.goes_on => "no script that it says".into(),
        None => ran::NOT_KEPT.into(),
        Some([]) => "no script".into(),
        Some(names) => {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            some(&names)
        }
    }
}

/// The checks of a gate's step: what is red first, then the longest.
fn checks(node: &Node) -> Option<String> {
    let mut units: Vec<_> = node.units.iter().collect();
    units.sort_by_key(|unit| (unit.state, std::cmp::Reverse(unit.ms)));
    let said = units.iter().map(|unit| {
        let (sign, _, _) = unit.state.look();
        // The time of a reused one is that of an earlier run.
        let ms = unit.ms.filter(|_| unit.state != State::Reused);
        let time = ms.map_or_else(String::new, |ms| format!(" {}", fmt::took(ms)));
        format!("{sign} {}{time}", unit.name)
    });
    let said: Vec<String> = said.collect();
    let said: Vec<&str> = said.iter().map(String::as_str).collect();
    (!said.is_empty()).then(|| some(&said))
}

fn fold(graph: &Graph, nodes: &[usize]) -> Tip {
    let of = || nodes.iter().map(|at| &graph.nodes[*at]);
    let count = fmt::count(nodes.len() as u64, "of them", "of them");
    let names: Vec<&str> = of().map(|node| node.name.as_str()).collect();
    Tip::new(format!("{count} in one line"))
        .fact("They are", label::counts(of(), false))
        .fact("Names", some(&names))
        .fact("Open", "a click shows each of them, z all of the picture")
}
