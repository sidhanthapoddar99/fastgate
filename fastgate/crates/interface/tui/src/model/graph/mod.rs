//! The work of one run as a graph: its scripts, its lints and type checks, the builds that served
//! more than one target, its tests, and which of them needed which. It is worked out from what the
//! run recorded, or says of itself while it goes on, and holds nothing that neither of them says.

mod doing;
mod ended;

use crate::theme::Role;
pub(crate) use doing::of_doing;
pub(crate) use ended::of_run;

/// The columns, from what comes first to what comes last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Column {
    Scripts,
    Checks,
    Builds,
    Tests,
}

impl Column {
    /// Of a target or a gate's step of this kind.
    fn of(kind: &str) -> Self {
        match kind {
            TEST => Self::Tests,
            _ => Self::Checks,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Scripts => "Scripts",
            Self::Checks => "Checks",
            Self::Builds => "Builds",
            Self::Tests => "Tests",
        }
    }
}

/// The kind of a target with tests.
const TEST: &str = "test";

/// Where a node stands. The order is that of what a person looks for first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum State {
    Failed,
    /// It did not run, or could not.
    NotRun,
    /// It was at work when the run stopped it.
    Stopped,
    Running,
    /// It builds, or its first test has not ended yet.
    Building,
    /// All it needs is there, and it starts when the run has room for it.
    Ready,
    /// A script that it needs is not done.
    Waiting,
    Passed,
    /// An earlier pass answered it.
    Reused,
    /// No target needs it any more.
    NotNeeded,
    Unknown,
}

impl State {
    /// Its sign, its word and its colour. The sign and the word say it without the colour.
    pub(crate) fn look(self) -> (&'static str, &'static str, Role) {
        match self {
            Self::Failed => ("✗", "failed", Role::Bad),
            Self::NotRun => ("!", "not run", Role::Warn),
            Self::Stopped => ("–", "stopped", Role::Dim),
            Self::Running => ("▶", "running", Role::Info),
            Self::Building => ("▷", "building", Role::Info),
            Self::Ready => ("·", "ready", Role::Text),
            Self::Waiting => ("…", "waiting", Role::Dim),
            Self::Passed => ("✓", "passed", Role::Ok),
            Self::Reused => ("=", "reused", Role::Ok),
            Self::NotNeeded => ("–", "not needed", Role::Dim),
            Self::Unknown => ("?", "not recorded", Role::Dim),
        }
    }

    /// It is red, or something red or a person kept it from its result, so it never hides among
    /// others.
    pub(crate) fn stands_out(self) -> bool {
        matches!(self, Self::Failed | Self::Stopped)
    }
}

/// Where the rest of what is known of a node stands in the record it was made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// Among the run's targets by start time, or among those of a running run.
    Target(usize),
    /// Among the passes the run reused.
    Reused(usize),
    /// Among the shared builds of the run's record.
    Build(usize),
    /// Everything that is known stands in the node.
    Node,
}

/// One check of a gate's step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unit {
    pub(crate) name: String,
    pub(crate) state: State,
    pub(crate) ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) column: Column,
    pub(crate) name: String,
    pub(crate) state: State,
    /// How long it took, or has gone on: behind a shared build what came after that. `None`: it
    /// never started, or nobody knows.
    pub(crate) ms: Option<u64>,
    /// How long it usually takes, while it goes on.
    pub(crate) usual_ms: Option<u64>,
    /// What it came to in a few words, such as `480 passed`. Empty where its state says it all.
    pub(crate) says: String,
    /// The scripts it needs, by name. `None`: not recorded.
    pub(crate) needs: Option<Vec<String>>,
    /// The nodes of those that are drawn, by place. A build has those of the target that made it.
    pub(crate) from: Vec<usize>,
    /// The shared build that this one took its tests from, by place, whoever made it. Of several
    /// the last one.
    pub(crate) build: Option<usize>,
    /// How long it built and tested, where it had a build of its own.
    pub(crate) phases: Option<(u64, u64)>,
    /// Why it did not run, was stopped, or waits.
    pub(crate) why: Option<String>,
    /// What needed this script and did not run because it failed, by place.
    pub(crate) blocked: Vec<usize>,
    /// What needed nothing of it, and did not start or was stopped once this had failed, by place.
    pub(crate) after: Vec<usize>,
    pub(crate) units: Vec<Unit>,
    pub(crate) source: Source,
}

impl Node {
    fn new(column: Column, name: impl Into<String>, state: State) -> Self {
        Self {
            column,
            name: name.into(),
            state,
            ms: None,
            usual_ms: None,
            says: String::new(),
            needs: None,
            from: Vec::new(),
            build: None,
            phases: None,
            why: None,
            blocked: Vec::new(),
            after: Vec::new(),
            units: Vec::new(),
            source: Source::Node,
        }
    }
}

/// What ended last, so that the run could not end before it, and what led to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Last {
    pub(crate) node: usize,
    /// The shared build that it made or had to wait for.
    pub(crate) build: Option<usize>,
    /// The script that let it start, or that build. `None` too where something else may have held
    /// it until then.
    pub(crate) after: Option<usize>,
}

/// A target's wait for the build of another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wait {
    pub(crate) target: String,
    pub(crate) maker: String,
    pub(crate) ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Graph {
    /// The scripts, then the rest: by start time, or in the run's own order while it goes on.
    pub(crate) nodes: Vec<Node>,
    /// `None` while the run goes on, and for one that was stopped.
    pub(crate) last: Option<Last>,
    /// The same in words with the time of each, where the run recorded its builds and more than one
    /// thing led to its end.
    pub(crate) chain: Option<String>,
    /// Who waited for a build of another target, the longest wait first.
    pub(crate) waits: Vec<Wait>,
    /// Which builds served more than one target is recorded.
    pub(crate) knows_builds: bool,
    /// The run goes on, so nodes keep their place.
    pub(crate) goes_on: bool,
    /// How long the run waited for a free build folder before it queued.
    pub(crate) folder_wait_ms: Option<u64>,
    /// What failed and is none of the nodes, such as the run itself.
    pub(crate) outside: Vec<String>,
}

impl Graph {
    /// The places of the targets and checks that need the script at `script`.
    pub(crate) fn needing(&self, script: usize) -> impl Iterator<Item = usize> + '_ {
        let nodes = self.nodes.iter().enumerate();
        let nodes = nodes.filter(|(_, node)| node.column != Column::Builds);
        nodes.filter_map(move |(at, node)| node.from.contains(&script).then_some(at))
    }

    pub(crate) fn node_of(&self, source: Source) -> Option<usize> {
        self.nodes.iter().position(|node| node.source == source)
    }

    /// Says of each node that did not run or was stopped what kept it from its end: a script it
    /// needs that failed, else what was red first, where the run says nothing of its own.
    fn blame(&mut self, first_red: Option<usize>) {
        for at in 0..self.nodes.len() {
            let Some((cause, needed)) = self.cause_of(at, first_red) else {
                continue;
            };
            let (name, stopped) = (&self.nodes[cause].name, self.nodes[at].state);
            let (why, says) = match (needed, stopped) {
                (true, _) => (format!("{name}, which it needs, failed"), "blocked by"),
                (_, State::Stopped) => (format!("stopped once {name} had failed"), "stopped after"),
                _ => (
                    format!("not started once {name} had failed"),
                    "not started after",
                ),
            };
            let says = format!("{says} {name}");
            (self.nodes[at].why, self.nodes[at].says) = (Some(why), says);
            let cause = &mut self.nodes[cause];
            let of = if needed {
                &mut cause.blocked
            } else {
                &mut cause.after
            };
            of.push(at);
        }
    }

    /// The node that kept this one from its end, and whether this one needs it.
    fn cause_of(&self, at: usize, first_red: Option<usize>) -> Option<(usize, bool)> {
        let node = &self.nodes[at];
        let failed = |script: &&usize| self.nodes[**script].state == State::Failed;
        match node.state {
            // One that ran and could not be judged was held up by nothing else.
            State::NotRun if node.ms.is_some() => return None,
            State::NotRun | State::Stopped => {}
            _ => return None,
        }
        if let Some(script) = node.from.iter().find(failed) {
            return Some((*script, true));
        }
        let first = first_red.filter(|red| *red != at && node.why.is_none())?;
        Some((first, false))
    }
}

#[cfg(test)]
mod tests;
