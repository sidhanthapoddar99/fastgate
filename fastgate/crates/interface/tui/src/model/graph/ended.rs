//! The graph of a run that ended, from what it recorded.

use super::{Column, Graph, Last, Node, Source, State, TEST, Unit, Wait};
use crate::app::opened::OpenTarget;
use crate::fmt;
use crate::model::runs::cases_of;
use crate::model::spent::started;
use fastgate_status::chain::{self, Chain, Work};
use fastgate_status::{CommandFailure, CommandRun, RunGraph, TargetCost, outcome};

/// The shortest wait for a build that is worth a line.
const A_LONG_WAIT_MS: u64 = 1_000;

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
    let chain = Chain::of(run);
    let mut last = chain.as_ref().and_then(|chain| made.last(chain));
    let red = made.red_first();
    let outside = made.outside();
    made.builds(last.as_mut());
    let links = chain.map(|chain| chain.links(run)).unwrap_or_default();
    let told = record.builds.is_some() && links.len() > 1;
    let mut graph = Graph {
        waits: made.waits(),
        nodes: made.nodes,
        last,
        chain: told.then(|| chain::in_words(&links, fmt::took)),
        knows_builds: record.builds.is_some(),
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
            phases: target.cost.and_then(|cost| self.phases(cost)),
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

    /// What it built and tested itself. A run that did not record its shared builds does not say
    /// whether the build was its own.
    fn phases(&self, cost: &TargetCost) -> Option<(u64, u64)> {
        let phases = cost.phases.read()?;
        let known = self.record.builds.is_some() && cost.kind == TEST;
        let build = phases.build_ms.filter(|ms| known && *ms > 0)?;
        Some((build, phases.test_ms?))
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

    /// The place of the test target `name`.
    fn test(&self, name: &str) -> Option<usize> {
        let is_it = |node: &Node| node.column == Column::Tests && node.name == name;
        self.nodes.iter().position(is_it)
    }

    /// Adds the shared builds after all else, so nothing moves, and joins each to the scripts of its
    /// maker and to the targets that used it. `last`: the one that set the end of the run.
    fn builds(&mut self, last: Option<&mut Last>) {
        let first = self.nodes.len();
        let builds = self.record.builds.as_deref().unwrap_or_default();
        for (at, build) in builds.iter().enumerate() {
            let maker = self.test(&build.made_by).map(|at| &self.nodes[at]);
            self.nodes.push(Node {
                ms: Some(build.wall_ms),
                needs: maker.and_then(|node| node.needs.clone()),
                from: maker.map_or_else(Vec::new, |node| node.from.clone()),
                source: Source::Build(at),
                ..Node::new(Column::Builds, build.title(), state_of(&build.status))
            });
        }
        let mut order: Vec<usize> = (0..builds.len()).collect();
        order.sort_by_key(|at| builds[*at].end_ms());
        for at in order {
            let users = builds[at].users.iter().map(|user| &user.target);
            for name in users.chain([&builds[at].made_by]) {
                if let Some(target) = self.test(name) {
                    self.nodes[target].build = Some(first + at);
                }
            }
        }
        if let Some((last, at)) = last.and_then(|last| last.build.map(|at| (last, at))) {
            last.build = Some(first + at);
            self.nodes[last.node].build = last.build;
        }
        let behind = self.nodes.iter_mut().filter(|node| node.build.is_some());
        for node in behind {
            let build = node.build.map(|at| &builds[at - first]);
            let mut costs = self.run.targets.iter();
            let cost = costs.find(|cost| cost.kind == TEST && cost.target == node.name);
            // The build has its time beside it, so what stands here is the rest.
            let rest = cost
                .zip(build)
                .and_then(|(cost, build)| cost.after_build(build));
            node.ms = node.ms.map(|ms| rest.unwrap_or(ms));
            node.phases = None;
        }
    }

    /// The end that `chain` tells, with the build still as its place in the record.
    fn last(&self, chain: &Chain) -> Option<Last> {
        let node = match chain.last {
            // They stand first, in the order of the record.
            Work::Script(at) => at,
            Work::Target(at) => {
                let cost = &self.run.targets[at];
                let column = Column::of(&cost.kind);
                let is_it = |node: &Node| node.column == column && node.name == cost.target;
                self.nodes.iter().position(is_it)?
            }
        };
        Some(Last {
            node,
            build: chain.build,
            after: chain.script,
        })
    }

    fn waits(&self) -> Vec<Wait> {
        let builds = self.record.builds.iter().flatten();
        let waits = builds.flat_map(|build| {
            let waited = |user: &fastgate_status::BuildUser| Wait {
                target: user.target.clone(),
                maker: build.made_by.clone(),
                ms: user.waited_ms,
            };
            build.users.iter().map(waited)
        });
        let mut waits: Vec<Wait> = waits.filter(|wait| wait.ms >= A_LONG_WAIT_MS).collect();
        waits.sort_by(|a, b| (b.ms, &a.target).cmp(&(a.ms, &b.target)));
        waits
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
