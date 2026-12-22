//! Which rows the time line has in a given height, and how wide its columns are.

use crate::app::opened::{OpenTarget, Spot};
use crate::fmt;
use crate::model::runs::{Silent, silent};
use fastgate_status::outcome;
use fastgate_status::{CommandRun, Part};

/// One row of the time line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::pages::opened) enum Row {
    /// Waited and got ready, in one row when there is little room.
    Early,
    Waited,
    Ready,
    /// A place among the run's targets.
    Target(usize),
    /// The targets that have no row of their own.
    Others(Vec<usize>),
    Finished,
    /// The time until a run was stopped that never told what it did.
    Untold,
    /// Why the parts before and after the targets are not known.
    Unknown,
    Reused,
}

impl Row {
    /// What the row tells of, where that is one thing with a row in the table too.
    pub(in crate::pages::opened) fn spot(&self) -> Option<Spot> {
        match self {
            Self::Early | Self::Waited | Self::Ready => Some(Spot::Startup),
            Self::Target(at) => Some(Spot::Target(*at)),
            Self::Finished => Some(Spot::Finishing),
            Self::Others(_) | Self::Untold | Self::Unknown | Self::Reused => None,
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

/// The rows that fit in `most`, in the order of time. The selected target always has one.
pub(in crate::pages::opened) fn rows(
    run: &CommandRun,
    targets: &[OpenTarget<'_>],
    selected: usize,
    most: usize,
) -> Vec<Row> {
    let (mut early, mut late) = around(run, targets);
    if early.len() == 2 && early.len() + late.len() + targets.len() > most {
        early = vec![Row::Early];
    }
    // The selected target and a count of the others leave room for the rest of the run, because
    // that time is part of the whole too.
    let least = targets.len().min(2);
    while early.len() + late.len() + least > most {
        if late.first() == Some(&Row::Finished) {
            late.remove(0);
        } else if early.pop().is_none() && late.pop().is_none() {
            break;
        }
    }
    let room = most.saturating_sub(early.len() + late.len());
    let middle = folded(targets, selected, room);
    early.into_iter().chain(middle).chain(late).collect()
}

/// What comes before the targets, and what comes after them.
fn around(run: &CommandRun, targets: &[OpenTarget<'_>]) -> (Vec<Row>, Vec<Row>) {
    let (mut early, mut late) = (Vec::new(), Vec::new());
    let untold = silent(run).is_some_and(|s| s != Silent::BeforeWork);
    match &run.parts {
        // The lines above the time line say why it is not known.
        Part::Unknown { .. } if untold && !targets.is_empty() => {}
        Part::Unknown { .. } if untold => late.push(Row::Untold),
        Part::Read(parts) => {
            let took = |ms: u64, row: Row| (ms > 0).then_some(row);
            early.extend(took(parts.waited_ms, Row::Waited));
            early.extend(took(parts.ready_ms, Row::Ready));
            let last = if untold { Row::Untold } else { Row::Finished };
            late.extend(took(parts.finished_ms, last));
        }
        _ => early.push(Row::Unknown),
    }
    if !run.reused.is_empty() {
        late.push(Row::Reused);
    }
    (early, late)
}

/// One row per target, or those that matter most and a row for the others.
fn folded(targets: &[OpenTarget<'_>], selected: usize, room: usize) -> Vec<Row> {
    if targets.len() <= room {
        return (0..targets.len()).map(Row::Target).collect();
    }
    let passed = |at: usize| {
        targets[at]
            .cost
            .is_some_and(|c| c.status == outcome::PASSED)
    };
    let wall = |at: usize| targets[at].cost.map_or(0, |c| c.wall_ms);
    let mut order: Vec<usize> = (0..targets.len()).collect();
    order.sort_by_key(|at| (*at != selected, passed(*at), std::cmp::Reverse(wall(*at))));
    let mut kept = order;
    let mut others = kept.split_off(room.saturating_sub(1).max(1).min(kept.len()));
    kept.sort_unstable();
    others.sort_unstable();
    let shown = kept.into_iter().map(Row::Target);
    shown
        .chain((room > 1).then_some(Row::Others(others)))
        .collect()
}

/// The columns, from the width of the window.
pub(super) struct Columns {
    pub(super) name: u16,
    pub(super) bar: u16,
    /// `None` in a narrow window, where the selected target's line says it.
    pub(super) written: Option<u16>,
    pub(super) result: u16,
}

pub(super) const TOOK: u16 = 8;

impl Columns {
    pub(super) fn of(width: u16, targets: &[OpenTarget<'_>]) -> Self {
        let longest = targets.iter().map(|t| fmt::cells(t.name)).max();
        let longest = longest.and_then(|n| u16::try_from(n).ok()).unwrap_or(0);
        // The least holds the longest word of a part, "finished up"; a narrow window gives the
        // cells it saves to the bars, so the usual end keeps its mark beside the run's end.
        let (least, most, written, result) = match width {
            150.. => (14, 30, Some(9), 18),
            118.. => (14, 22, Some(9), 18),
            _ => (12, 14, None, 16),
        };
        let name = longest.clamp(least, most);
        let columns = 2 + name + TOOK + result + written.unwrap_or(0);
        let between = if written.is_some() { 8 } else { 6 };
        Self {
            name,
            bar: width.saturating_sub(columns + between),
            written,
            result,
        }
    }
}
