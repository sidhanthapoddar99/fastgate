//! What set the end of a run: the work that ended last, the shared build it had to wait for or made
//! itself, and the script or the target that let that begin. Each step back stands only on what the
//! run recorded.

use crate::doc::{CommandRun, RunGraph, SharedBuild, TargetCost};
use crate::outcome;
use fastgate_base::wait_for::WaitFor;

/// What needs something starts this soon after its end, unless something else holds it.
const AT_ONCE_MS: u64 = 1_000;

/// Less than this is no wait, only the time it takes to read what another target built.
const A_WAIT_MS: u64 = 100;

/// A step of a gate that took less than this is not worth a word.
const A_STEP_MS: u64 = 1_000;

/// Work of a run, by its place in the run's own lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// Among the scripts of its graph.
    Script(usize),
    /// Among its targets.
    Target(usize),
}

/// The work that led to the end of a run, from what began first to what ended last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// What set the end of the target that built before in the same folder, or of the step before in
    /// a gate, whose steps run one after another.
    pub before: Option<Box<Self>>,
    /// The script that let the next one begin. `None` too where something else may have held that.
    pub script: Option<usize>,
    /// The shared build in the time of the last one, or that it waited for.
    pub build: Option<usize>,
    pub last: Work,
}

/// One work of a chain with the part of the run's time that was its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link<'a> {
    Script { name: &'a str, ms: u64 },
    Build { build: &'a SharedBuild, ms: u64 },
    Target { name: &'a str, ms: u64 },
}

impl Link<'_> {
    pub fn ms(&self) -> u64 {
        match self {
            Self::Script { ms, .. } | Self::Build { ms, .. } | Self::Target { ms, .. } => *ms,
        }
    }

    fn in_words(&self) -> String {
        match self {
            Self::Script { name, .. } | Self::Target { name, .. } => (*name).to_owned(),
            Self::Build { build, .. } => build.in_words(),
        }
    }
}

impl Chain {
    /// That of a run which came to its own end. `None` for one that was stopped, and where nothing
    /// says when its work ended.
    pub fn of(run: &CommandRun) -> Option<Self> {
        let record = run.graph.as_ref()?;
        if run.result == outcome::INTERRUPTED {
            return None;
        }
        let seen = Seen::new(run, record);
        let end = *seen.ends.iter().max_by_key(|(ms, _)| *ms)?;
        Some(seen.chain_to(end))
    }

    /// Each work with its time, the first one first. The times of a chain with a build add up to the
    /// time from the begin of the first to the end of the last, but for the moments between them. An
    /// earlier step of a gate, or an earlier turn, that took no second is left out.
    pub fn links<'a>(&self, run: &'a CommandRun) -> Vec<Link<'a>> {
        let mut steps = vec![self.own_links(run)];
        let mut before = self.before.as_deref();
        while let Some(step) = before {
            let links = step.own_links(run);
            if links.iter().map(Link::ms).sum::<u64>() >= A_STEP_MS {
                steps.push(links);
            }
            before = step.before.as_deref();
        }
        steps.into_iter().rev().flatten().collect()
    }

    fn own_links<'a>(&self, run: &'a CommandRun) -> Vec<Link<'a>> {
        let Some(record) = &run.graph else {
            return Vec::new();
        };
        let script = |at: usize| Link::Script {
            name: &record.scripts[at].name,
            ms: record.scripts[at].wall_ms,
        };
        let build = (self.build).and_then(|at| record.builds.as_ref()?.get(at));
        let last = match self.last {
            Work::Script(at) => script(at),
            Work::Target(at) => {
                let target = &run.targets[at];
                let own = build.and_then(|build| target.after_build(build));
                Link::Target {
                    name: &target.target,
                    ms: own.unwrap_or(target.wall_ms),
                }
            }
        };
        let built = build.map(|build| Link::Build {
            build,
            ms: build.wall_ms,
        });
        let first = self.script.map(script);
        first.into_iter().chain(built).chain([last]).collect()
    }
}

/// `gen-types 3s, then the build of api and web 16s, then api-tests 9s`, with each time as `took`
/// writes it.
pub fn in_words(links: &[Link<'_>], took: impl Fn(u64) -> String) -> String {
    let each = |link: &Link<'_>| format!("{} {}", link.in_words(), took(link.ms()));
    let all: Vec<String> = links.iter().map(each).collect();
    all.join(", then ")
}

/// What `target` waited for before it began, where the run says it.
fn held(target: &TargetCost) -> Option<WaitFor> {
    target.held.queued_for.as_deref().and_then(WaitFor::of)
}

/// A run and when each of its works ended, from the run's start. Not all of them say it.
struct Seen<'a> {
    run: &'a CommandRun,
    record: &'a RunGraph,
    ends: Vec<(u64, Work)>,
}

impl<'a> Seen<'a> {
    fn new(run: &'a CommandRun, record: &'a RunGraph) -> Self {
        let scripts = record.scripts.iter().enumerate();
        let scripts = scripts.filter_map(|(at, script)| {
            let start = script.start_ms?;
            Some((start.saturating_add(script.wall_ms), Work::Script(at)))
        });
        let targets = run.targets.iter().enumerate();
        let targets = targets
            .filter(|(_, target)| target.started())
            .filter_map(|(at, target)| Some((target.end_ms?, Work::Target(at))));
        Self {
            ends: scripts.chain(targets).collect(),
            run,
            record,
        }
    }

    fn chain_to(&self, (end, last): (u64, Work)) -> Chain {
        let mut chain = Chain {
            before: None,
            script: None,
            build: None,
            last,
        };
        let Work::Target(at) = last else {
            return chain;
        };
        let target = &self.run.targets[at];
        chain.build = self.build_of(target);
        let build = chain.build.map(|at| &self.builds()[at]);
        let first = match build {
            Some(build) => self.maker_of(build),
            None => Some(target),
        };
        chain.script = first.and_then(|first| self.script_before(first));
        let began = match (chain.script, build) {
            (Some(at), _) => self.record.scripts[at].start_ms,
            (None, Some(build)) => Some(build.start_ms),
            (None, None) => target.start_ms,
        };
        let turn = self.turn_before(target);
        let before =
            turn.or_else(|| began.and_then(|began| self.step_before(&target.kind, (began, end))));
        chain.before = before.map(|before| Box::new(self.chain_to(before)));
        chain
    }

    /// The target of this run whose end gave `target` its turn in the folder that both build in. The
    /// run records the wait and not whom it was for, so it is known where exactly one ended just as
    /// this one began.
    fn turn_before(&self, target: &TargetCost) -> Option<(u64, Work)> {
        let start = target.start_ms?;
        if held(target) != Some(WaitFor::Build) {
            return None;
        }
        let just_before = |(ms, work): &&(u64, Work)| {
            let same_step =
                matches!(work, Work::Target(at) if self.run.targets[*at].kind == target.kind);
            same_step && *ms <= start && start - *ms <= AT_ONCE_MS
        };
        let mut ended = self.ends.iter().filter(just_before);
        let only = ended.next()?;
        ended.next().is_none().then_some(*only)
    }

    /// What ended last of the other steps of a gate that were over when this one `began`. `None`
    /// too when one of them still went on: such steps do not wait for each other.
    fn step_before(&self, kind: &str, (began, end): (u64, u64)) -> Option<(u64, Work)> {
        let others = self.ends.iter().filter(|(_, work)| match work {
            Work::Target(at) => self.run.targets[*at].kind != kind,
            Work::Script(_) => false,
        });
        let mut others = others.filter(|(ms, _)| *ms < end);
        let (ms, work) = *others.clone().max_by_key(|(ms, _)| *ms)?;
        others.all(|(ms, _)| *ms <= began).then_some((ms, work))
    }

    fn builds(&self) -> &'a [SharedBuild] {
        self.record.builds.as_deref().unwrap_or_default()
    }

    /// The last shared build that `target` made, or had to wait for.
    fn build_of(&self, target: &TargetCost) -> Option<usize> {
        if target.kind != TargetCost::TEST {
            return None;
        }
        let held = |build: &SharedBuild| {
            let waited = |user: &crate::doc::BuildUser| {
                user.target == target.target && user.waited_ms >= A_WAIT_MS
            };
            build.made_by == target.target || build.users.iter().any(waited)
        };
        let builds = self.builds().iter().enumerate();
        let builds = builds.filter(|(_, build)| held(build));
        builds
            .max_by_key(|(_, build)| build.end_ms())
            .map(|(at, _)| at)
    }

    /// The target that made `build`, when it began with that: else something of its own came first,
    /// and no script let the build begin.
    fn maker_of(&self, build: &SharedBuild) -> Option<&'a TargetCost> {
        let mut tests = self
            .run
            .targets
            .iter()
            .filter(|t| t.kind == TargetCost::TEST);
        let maker = tests.find(|target| target.target == build.made_by)?;
        let before = build.start_ms.saturating_sub(maker.start_ms?);
        (before <= AT_ONCE_MS).then_some(maker)
    }

    /// The script that let `target` begin. A target says it since 0.8.1. Of an older one it is known
    /// where the target began as the script ended, and nothing else ended between the two: else it
    /// may have waited for threads or memory.
    fn script_before(&self, target: &TargetCost) -> Option<usize> {
        let (ended, script) = self.last_script_of(target)?;
        let known = match held(target) {
            Some(WaitFor::Step) => true,
            None | Some(WaitFor::Setup | WaitFor::Serial) => {
                self.began_at_once(target.start_ms?, (ended, script))
            }
            Some(_) => false,
        };
        known.then_some(script)
    }

    fn began_at_once(&self, start: u64, (ended, script): (u64, usize)) -> bool {
        let between =
            |(ms, work): &(u64, Work)| *work != Work::Script(script) && *ms > ended && *ms <= start;
        start.saturating_sub(ended) <= AT_ONCE_MS
            && start + AT_ONCE_MS >= ended
            && !self.ends.iter().any(between)
    }

    /// Of the scripts that `target` needs, the one that ended last, and when. Those that ran for a
    /// step of a gate ran for all of that step.
    fn last_script_of(&self, target: &TargetCost) -> Option<(u64, usize)> {
        let kind = target.kind.as_str();
        let mut needs = self.record.targets.iter();
        let needs = needs.find(|t| t.kind == kind && t.target == target.target);
        let needs = needs.and_then(|t| t.needs.as_deref()).unwrap_or_default();
        let needed = |at: usize| {
            let script = &self.record.scripts[at];
            script.kind == kind && (kind != TargetCost::TEST || needs.contains(&script.name))
        };
        let ends = self.ends.iter().filter_map(|(ms, work)| match work {
            Work::Script(at) if needed(*at) => Some((*ms, *at)),
            _ => None,
        });
        ends.max()
    }
}

#[cfg(test)]
mod tests;
