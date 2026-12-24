//! The graph of a run that goes on, from what it says of itself at this moment.

use super::{Column, Graph, Node, Source, State};
use fastgate_base::progress::{self, Step, Target};

/// `targets` and `steps` as the run tells them, at `now_ms` on the clock of their moments.
pub(crate) fn of_doing(targets: &[Target], steps: &[Step], now_ms: u64) -> Graph {
    let spent = |started: Option<u64>, ended: Option<u64>| {
        started.map(|at| ended.unwrap_or(now_ms).saturating_sub(at))
    };
    let script = |step: &Step| Node {
        ms: spent(step.started_ms, step.ended_ms),
        ..Node::new(
            Column::Scripts,
            &step.name,
            match step.state {
                progress::State::Queued => State::Ready,
                progress::State::Building | progress::State::Running => State::Running,
                progress::State::Passed => State::Passed,
                progress::State::Failed => State::Failed,
                // A run says so of one that no target needs any more.
                progress::State::NotRun => State::NotNeeded,
            },
        )
    };
    let mut nodes: Vec<Node> = steps.iter().map(script).collect();
    for (at, target) in targets.iter().enumerate() {
        let places = |name: &String| steps.iter().position(|step| step.name == *name);
        let from: Vec<usize> = target.needs.iter().filter_map(places).collect();
        let missing: Vec<&str> = from
            .iter()
            .filter(|at| !matches!(nodes[**at].state, State::Passed | State::NotNeeded))
            .map(|at| nodes[*at].name.as_str())
            .collect();
        let state = match target.state {
            progress::State::Queued if missing.is_empty() => State::Ready,
            progress::State::Queued => State::Waiting,
            progress::State::Building => State::Building,
            progress::State::Running => State::Running,
            progress::State::Passed if target.started_ms.is_none() => State::Reused,
            progress::State::Passed => State::Passed,
            progress::State::Failed => State::Failed,
            progress::State::NotRun if target.started_ms.is_some() => State::Stopped,
            progress::State::NotRun => State::NotRun,
        };
        let why = match (state, &target.waits) {
            (State::Waiting, _) => Some(format!("it waits for {}", missing.join(", "))),
            (_, Some(lacks)) => Some(format!("it waits for room to start a command: {lacks}")),
            _ => None,
        };
        let column = match target.rung {
            Some(_) => Column::Checks,
            None => Column::Tests,
        };
        nodes.push(Node {
            ms: spent(target.started_ms, target.ended_ms),
            usual_ms: target.usual_ms,
            // The run's file names none both for a target that needs none and for one of a
            // fastgate that does not say it.
            needs: (!target.needs.is_empty()).then(|| target.needs.clone()),
            from,
            why,
            source: Source::Target(at),
            ..Node::new(column, target.label(), state)
        });
    }
    let scripts = steps.iter().enumerate();
    let scripts = scripts.map(|(at, step)| (step.state, step.ended_ms, at));
    let ended = targets.iter().enumerate();
    let ended = ended.map(|(at, t)| (t.state, t.ended_ms, steps.len() + at));
    let red = scripts
        .chain(ended)
        .filter(|(state, ..)| *state == progress::State::Failed)
        .min_by_key(|(_, ended, at)| (ended.unwrap_or(u64::MAX), *at));
    let mut graph = Graph {
        nodes,
        last: None,
        chain: None,
        waits: Vec::new(),
        knows_builds: false,
        goes_on: true,
        folder_wait_ms: None,
        outside: Vec::new(),
    };
    graph.blame(red.map(|(.., at)| at));
    graph
}
