//! Which rows the time line has in a given height, and how wide its columns are.

use crate::app::opened::{OpenTarget, Spot};
use crate::fmt;
use crate::model::runs::{outcome, silent};
use crate::pages::opened::timebox::Drawn;
use crate::theme::Role;
use fastgate_status::{CommandRun, Part, SharedBuild};

/// One row of the time line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::pages::opened) enum Row {
    /// The run itself, with its parts.
    Whole,
    /// What the colours of that bar mean and how long each part was, for a run without a table to
    /// say it.
    Parts,
    /// Why the parts are not known.
    Unknown,
    /// A place among the builds that served more than one target.
    Build(usize),
    /// A place among the run's targets.
    Target(usize),
    /// The targets that have no row of their own.
    Others(Vec<usize>),
    /// The targets that did not run, all in one row.
    Reused,
    /// One of them, by its place.
    ReusedOne(usize),
}

impl Row {
    /// What the row tells of, where that is one thing with a row in the table too.
    pub(in crate::pages::opened) fn spot(&self) -> Option<Spot> {
        match self {
            Self::Whole => Some(Spot::Whole),
            Self::Target(at) => Some(Spot::Target(*at)),
            Self::Parts
            | Self::Unknown
            | Self::Build(_)
            | Self::Others(_)
            | Self::Reused
            | Self::ReusedOne(_) => None,
        }
    }

    /// Whether it tells of this, alone or among others.
    pub(in crate::pages::opened) fn tells_of(&self, spot: Spot) -> bool {
        match (self, spot) {
            (Self::Others(all), Spot::Target(at)) => all.contains(&at),
            _ => self.spot() == Some(spot),
        }
    }
}

/// The rows that fit in `most`. The run itself gives way last, then the chosen target, or else
/// the one that failed or took longest.
pub(in crate::pages::opened) fn rows(drawn: &Drawn<'_>, most: usize) -> Vec<Row> {
    let Some(room) = most.checked_sub(1) else {
        return Vec::new();
    };
    let targets = &drawn.targets;
    let mut parts = parts(drawn.run, targets.is_empty());
    let mut reused = match (drawn.run.reused.len(), drawn.chosen) {
        (0, _) => Vec::new(),
        (all, None) => (0..all).map(Row::ReusedOne).collect(),
        (_, Some(_)) => vec![Row::Reused],
    };
    // One target and a count of the others.
    let least = targets.len().min(2);
    let taken = |parts: &Option<Row>, reused: &[Row]| usize::from(parts.is_some()) + reused.len();
    if taken(&parts, &reused) + least > room {
        reused.clear();
    }
    if taken(&parts, &reused) + least > room {
        parts = None;
    }
    let left = room - taken(&parts, &reused);
    // The table and the graph tell of them too, so they stand here only beside every target.
    let builds = shared_builds(drawn.run).len();
    let builds = match builds + targets.len() <= left {
        true => builds,
        false => 0,
    };
    let middle = folded(targets, drawn.chosen, left - builds);
    std::iter::once(Row::Whole)
        .chain(parts)
        .chain((0..builds).map(Row::Build))
        .chain(middle)
        .chain(reused)
        .collect()
}

/// Those that the run recorded.
pub(super) fn shared_builds(run: &CommandRun) -> &[SharedBuild] {
    let graph = run.graph.as_ref();
    let builds = graph.and_then(|graph| graph.builds.as_deref());
    builds.unwrap_or_default()
}

/// `build api, web`, so that nobody takes it for a target.
pub(super) fn build_name(build: &SharedBuild) -> String {
    format!("build {}", build.title())
}

/// `✓ for 3 targets`.
pub(super) fn build_result(build: &SharedBuild) -> (Role, String) {
    let (sign, _, role) = outcome(&build.status);
    let served = 1 + build.users.len() as u64;
    let served = fmt::count(served, "target", "targets");
    (role, format!("{sign} for {served}"))
}

/// What stands under the bar of the run to explain it.
fn parts(run: &CommandRun, no_target: bool) -> Option<Row> {
    let silent = silent(run).is_some();
    match &run.parts {
        // Its table has the colours in its heading and each time.
        Part::Read(_) if !silent && !no_target => None,
        Part::Read(_) => Some(Row::Parts),
        // What else is said of the run tells why.
        _ if silent => None,
        _ => Some(Row::Unknown),
    }
}

/// One row per target, or those that matter most and a row for the others.
fn folded(targets: &[OpenTarget<'_>], chosen: Option<usize>, room: usize) -> Vec<Row> {
    if targets.len() <= room {
        return (0..targets.len()).map(Row::Target).collect();
    }
    let passed = |at: usize| {
        targets[at]
            .cost
            .is_some_and(|c| c.status == fastgate_status::outcome::PASSED)
    };
    let wall = |at: usize| targets[at].cost.map_or(0, |c| c.wall_ms);
    let mut kept: Vec<usize> = (0..targets.len()).collect();
    kept.sort_by_key(|at| {
        (
            Some(*at) != chosen,
            passed(*at),
            std::cmp::Reverse(wall(*at)),
        )
    });
    let mut others = kept.split_off(room.saturating_sub(1).max(1).min(room));
    kept.sort_unstable();
    others.sort_unstable();
    let shown = kept.into_iter().map(Row::Target);
    shown
        .chain((room > 1).then_some(Row::Others(others)))
        .collect()
}

/// The columns, from the width of the box.
pub(super) struct Columns {
    pub(super) name: u16,
    pub(super) bar: u16,
    pub(super) result: u16,
}

pub(super) const TOOK: u16 = 8;
/// The mark before a row, and the space between two columns.
pub(super) const GAP: u16 = 2;
/// `whole run`, and the count of the targets over it.
const NAME: u16 = 10;
/// The bars keep this many cells: first the words of the result give way to its sign, then the
/// names.
const BAR: u16 = 15;
pub(super) const SIGN: u16 = 1;
/// With this many, a long name is cut before it takes more than a third of the room.
const ROOMY: u16 = 24;

/// The longest result of a box whose rows are all in view.
fn longest_result(drawn: &Drawn<'_>) -> u16 {
    let costs = drawn.targets.iter().filter_map(|t| t.cost);
    let results = costs.map(|cost| super::result(cost).1);
    let failed = drawn.run.failures.iter().map(|f| super::ended(&f.status).1);
    let reused = drawn.run.reused.first().map(|_| super::REUSED.to_owned());
    let builds = shared_builds(drawn.run).iter();
    let builds = builds.map(|build| build_result(build).1);
    let all = results.chain(failed).chain(reused).chain(builds);
    let all = all.chain([super::ended(&drawn.run.result).1]);
    let longest = all.map(|text| fmt::cells(&text)).max().unwrap_or(0);
    u16::try_from(longest).unwrap_or(u16::MAX)
}

impl Columns {
    pub(super) fn of(width: u16, drawn: &Drawn<'_>) -> Self {
        let reused = drawn.run.reused.iter().map(|r| r.target.as_str());
        let reused = reused.filter(|_| drawn.chosen.is_none());
        let names = drawn.targets.iter().map(|t| t.name).chain(reused);
        let names = names.map(fmt::cells);
        let builds = shared_builds(drawn.run).iter();
        let builds = builds.map(|build| fmt::cells(&build_name(build)));
        let longest = names.chain(builds).max().unwrap_or(0);
        let longest = u16::try_from(longest).unwrap_or(u16::MAX);
        let room = |result: u16| width.saturating_sub(4 * GAP + TOOK + result);
        let wide = match drawn.chosen {
            Some(_) if width >= 118 => 18,
            Some(_) => 16,
            None => longest_result(drawn),
        };
        let result = match room(wide) >= NAME + BAR {
            true => wide,
            false => SIGN,
        };
        let room = room(result);
        let most = (room / 3).max(room.saturating_sub(ROOMY)).clamp(NAME, 30);
        let name = longest.clamp(NAME, most).min(room.saturating_sub(BAR));
        Self {
            name,
            bar: room - name,
            result,
        }
    }
}
