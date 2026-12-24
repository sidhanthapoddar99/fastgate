//! The graph of a run that ended, from what it recorded.

use super::{Column, Graph, Last, Node, Source, State, TEST, Unit};
use crate::app::opened::OpenTarget;
use crate::fmt;
use crate::model::runs::{cases_of, silent};
use crate::model::spent::started;
use fastgate_status::{CommandFailure, CommandRun, RunGraph, TargetCost, outcome};

/// What needs a script starts this soon after its end, unless something else holds it.
const AT_ONCE_MS: u64 = 1_000;

/// `targets`: those of the run by start time. `None`: the run did not record what they needed.
pub(crate) fn of_run(run: &CommandRun, targets: &[OpenTarget<'_>]) -> Option<Graph> {
    let record = run.graph.as_ref()?;
    let mut made = Made {
        run,
        record,
        nodes: record.scripts.iter().map(script).collect(),
        kinds: record.scripts.iter().map(|s| s.kind.clone()).collect(),
        first_red: Vec::new(),
        outside: Vec::new(),
    };
    for (at, target) in targets.iter().enumerate() {
        made.target(at, target);
    }
    made.reused();
    made.never_ran();
    let (last, red) = (made.last(), made.red_first());
    let outside = made.outside();
    let mut graph = Graph {
        nodes: made.nodes,
        last,
        goes_on: false,
        folder_wait_ms: record.folder_wait_ms,
        outside,
    };
    graph.blame(red);
    Some(graph)
}

fn script(script: &fastgate_status::ScriptCost) -> Node {
    let state = match script.status.as_str() {
        outcome::PASSED => State::Passed,
        _ => State::Failed,
    };
    Node {
        ms: Some(script.wall_ms),
        ..Node::new(Column::Scripts, &script.name, state)
    }
}

fn state_of(status: &str) -> State {
    match status {
        outcome::PASSED => State::Passed,
        outcome::FAILED => State::Failed,
        outcome::INTERRUPTED => State::Stopped,
        // A target without a test could not say anything either.
        outcome::NOT_RUN | outcome::NO_TESTS => State::NotRun,
        _ => State::Unknown,
    }
}

struct Made<'a> {
    run: &'a CommandRun,
    record: &'a RunGraph,
    nodes: Vec<Node>,
    /// Whom each script ran for. Two of a gate's steps can run a script of the same name.
    kinds: Vec<String>,
    /// When each red node was red, from the run's start.
    first_red: Vec<(u64, usize)>,
    outside: Vec<String>,
}

impl Made<'_> {
    fn target(&mut self, at: usize, target: &OpenTarget<'_>) {
        let kind = target.cost.map_or(TEST, |cost| cost.kind.as_str());
        if target.cost.is_none() && self.needs(kind, target.name).is_none() {
            return self.no_target(at, target.name);
        }
        let failure = self.run.failures.iter().find(|f| f.target == target.name);
        let state = match (target.cost, failure) {
            (Some(cost), _) => state_of(&cost.status),
            (None, Some(failure)) => state_of(&failure.status),
            (None, None) => State::Unknown,
        };
        let units = self.units(kind);
        let mut node = Node {
            ms: target.cost.filter(|c| started(c)).map(|c| c.wall_ms),
            says: target.cost.map_or_else(String::new, |c| says(c, &units)),
            why: failure.filter(|_| state == State::NotRun).and_then(why_not),
            units,
            source: Source::Target(at),
            ..Node::new(Column::of(kind), target.name, state)
        };
        self.join(kind, &mut node);
        let red = self.needs(kind, target.name).and_then(|t| t.first_red_ms);
        let ended = target.cost.and_then(|cost| cost.end_ms);
        if let Some(ms) = red.or(ended).filter(|_| state == State::Failed) {
            self.first_red.push((ms, self.nodes.len()));
        }
        self.nodes.push(node);
    }

    /// A failure under a name that no target has: one of the scripts, or the run itself.
    fn no_target(&mut self, at: usize, name: &str) {
        let scripts = &mut self.nodes[..self.kinds.len()];
        match scripts.iter_mut().find(|node| node.name == name) {
            Some(script) => script.source = Source::Target(at),
            None => self.outside.push(name.to_owned()),
        }
    }

    /// What failed and is none of the nodes. A red run without a red node says so too.
    fn outside(&mut self) -> Vec<String> {
        let mut outside = std::mem::take(&mut self.outside);
        let passed = |state: State| matches!(state, State::Passed | State::Reused);
        let clean = self.nodes.iter().all(|node| passed(node.state));
        if outside.is_empty() && clean && self.run.result != outcome::PASSED {
            outside.push(format!("fastgate {}", self.run.command));
        }
        outside
    }

    fn needs(&self, kind: &str, target: &str) -> Option<&fastgate_status::TargetNeeds> {
        let mut all = self.record.targets.iter();
        all.find(|t| t.kind == kind && t.target == target)
    }

    /// Joins `node` to its scripts. Those that ran for a step of a gate ran for all of that step.
    fn join(&mut self, kind: &str, node: &mut Node) {
        let names: Option<Vec<String>> = match kind {
            TEST => self.needs(kind, &node.name).and_then(|t| t.needs.clone()),
            _ => {
                let ran = self.record.scripts.iter().filter(|s| s.kind == kind);
                Some(ran.map(|s| s.name.clone()).collect())
            }
        };
        for name in names.iter().flatten() {
            let found = (0..self.kinds.len())
                .find(|at| self.kinds[*at] == kind && self.nodes[*at].name == *name);
            // What a pass answered needed no script, so none is missing.
            if found.is_some() || node.state != State::Reused {
                node.from
                    .push(found.unwrap_or_else(|| self.missing(kind, name)));
            }
        }
        node.needs = names;
    }

    /// The place of a script that a target needs and that the record does not hold: it did not
    /// run, or the run was stopped before it could say its scripts.
    fn missing(&mut self, kind: &str, name: &str) -> usize {
        let state = match self.run.result == outcome::INTERRUPTED {
            true => State::Unknown,
            false => State::NotRun,
        };
        // The scripts stand first, so everything after this one moves by one place.
        let at = self.kinds.len();
        self.nodes
            .insert(at, Node::new(Column::Scripts, name, state));
        self.kinds.push(kind.to_owned());
        for (_, red) in self.first_red.iter_mut().filter(|(_, red)| *red >= at) {
            *red += 1;
        }
        at
    }

    fn units(&self, kind: &str) -> Vec<Unit> {
        let of = self.record.units.iter().filter(|unit| unit.kind == kind);
        let unit = |unit: &fastgate_status::UnitCost| Unit {
            name: unit.name.clone(),
            state: match unit.reused {
                true => State::Reused,
                false => state_of(&unit.status),
            },
            ms: unit.wall_ms,
        };
        of.map(unit).collect()
    }

    fn reused(&mut self) {
        for (at, pass) in self.run.reused.iter().enumerate() {
            let known = self.record.targets.iter().find(|t| t.target == pass.target);
            let kind = known.map_or(TEST, |t| t.kind.as_str()).to_owned();
            let mut node = Node {
                source: Source::Reused(at),
                ..Node::new(Column::of(&kind), &pass.target, State::Reused)
            };
            self.join(&kind, &mut node);
            self.nodes.push(node);
        }
    }

    /// What the run was to do and nothing says that it did: a target, or a whole step of a gate.
    fn never_ran(&mut self) {
        let has = |nodes: &[Node], kind: &str, name: &str| {
            let column = Column::of(kind);
            nodes.iter().any(|n| n.column == column && n.name == name)
        };
        let record = self.record;
        for target in record.targets.iter().filter(|t| t.kind == TEST) {
            if has(&self.nodes, TEST, &target.target) {
                continue;
            }
            let mut node = Node::new(Column::Tests, &target.target, State::NotRun);
            if self.run.result == outcome::INTERRUPTED {
                node.why = Some("the run was stopped before it ended".into());
            }
            self.join(TEST, &mut node);
            self.nodes.push(node);
        }
        for unit in &record.units {
            if has(&self.nodes, &unit.kind, &unit.kind) {
                continue;
            }
            let units = self.units(&unit.kind);
            let state = match units.iter().all(|unit| unit.state == State::Reused) {
                true => State::Reused,
                false => State::NotRun,
            };
            let mut node = Node::new(Column::Checks, &unit.kind, state);
            node.says = fmt::count(units.len() as u64, "check", "checks");
            node.units = units;
            self.join(&unit.kind, &mut node);
            self.nodes.push(node);
        }
    }

    /// When each node ended, from the run's start. Not all of them say it.
    fn ends(&self) -> Vec<(u64, usize)> {
        let scripts = self.record.scripts.iter().enumerate();
        let scripts = scripts.filter_map(|(at, s)| Some((s.start_ms? + s.wall_ms, at)));
        let targets = self.nodes.iter().enumerate().filter_map(|(at, node)| {
            let cost = self.cost(node)?;
            Some((cost.end_ms.filter(|_| started(cost))?, at))
        });
        scripts.chain(targets).collect()
    }

    fn cost(&self, node: &Node) -> Option<&TargetCost> {
        let kind = |cost: &&TargetCost| Column::of(&cost.kind) == node.column;
        let named = |cost: &&TargetCost| cost.target == node.name;
        let mut costs = self.run.targets.iter().filter(kind).filter(named);
        costs.next().filter(|_| node.column != Column::Scripts)
    }

    /// Only of a run that came to its own end. The script that let the last target start is known
    /// where the target started as the script ended and nothing else ended between the two: else
    /// it may have waited for threads or memory, which no run records.
    fn last(&self) -> Option<Last> {
        if self.run.result == outcome::INTERRUPTED || silent(self.run).is_some() {
            return None;
        }
        let ends = self.ends();
        let (_, node) = *ends.iter().max_by_key(|(ms, _)| *ms)?;
        let start = self.cost(&self.nodes[node]).and_then(|cost| cost.start_ms);
        let of = |place: usize| ends.iter().find(|(_, at)| *at == place).map(|(ms, _)| *ms);
        let needed = self.nodes[node].from.iter();
        let script = needed.filter_map(|at| Some((of(*at)?, *at))).max();
        let after = script.zip(start).filter(|((ended, script), start)| {
            let between = |(ms, at): &(u64, usize)| at != script && *ms > *ended && ms <= start;
            start.saturating_sub(*ended) <= AT_ONCE_MS
                && start + AT_ONCE_MS >= *ended
                && !ends.iter().any(between)
        });
        Some(Last {
            node,
            after: after.map(|((_, script), _)| script),
        })
    }

    /// The first thing that was red. A run stops at that, so what did not run afterwards did not
    /// because of it.
    fn red_first(&self) -> Option<usize> {
        let scripts = self.record.scripts.iter().enumerate();
        let scripts = scripts
            .filter(|(at, _)| self.nodes[*at].state == State::Failed)
            .map(|(at, s)| (s.start_ms.unwrap_or(0) + s.wall_ms, at));
        scripts
            .chain(self.first_red.iter().copied())
            .min()
            .map(|(_, at)| at)
    }
}

/// `480 passed`, `3 of 214 failed`, or how many checks a gate's step had.
fn says(cost: &TargetCost, units: &[Unit]) -> String {
    match &cost.cases {
        Some(c) if c.failed > 0 => format!(
            "{} of {} failed",
            fmt::number(c.failed.into()),
            fmt::number(cases_of(c))
        ),
        Some(c) if cost.status == outcome::PASSED => {
            format!("{} passed", fmt::number(c.passed.into()))
        }
        _ if cost.status == outcome::NO_TESTS => "no tests".into(),
        _ if !units.is_empty() => fmt::count(units.len() as u64, "check", "checks"),
        _ => String::new(),
    }
}

/// Why nothing of it could be judged, as the run said it.
fn why_not(failure: &CommandFailure) -> Option<String> {
    let first = failure.cause.first().map(|line| line.trim().to_owned());
    failure.why.clone().or(first).filter(|why| !why.is_empty())
}
