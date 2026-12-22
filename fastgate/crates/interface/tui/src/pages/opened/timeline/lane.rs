//! One target on the time line of its run.

use crate::model::spent::{Own, before, own};
use crate::theme::{Activity, Phase, Role, Theme};
use crate::widgets::bar;
use fastgate_status::{CommandParts, TargetCost};
use ratatui::text::Span;

/// For a target whose time was measured and its parts were not.
const NO_PARTS: &str = "╌";

/// When it started and ended. A target that was stopped ended with its run, so its place is
/// known from its length.
fn place(cost: &TargetCost, whole: u64) -> Option<(u64, u64)> {
    match (cost.start_ms, cost.end_ms) {
        (Some(start), Some(end)) => Some((start, end)),
        _ if cost.status == fastgate_status::outcome::INTERRUPTED && cost.wall_ms > 0 => {
            Some((whole.checked_sub(cost.wall_ms)?, whole))
        }
        _ => None,
    }
}

/// The bar of a target: where it starts, and its parts one after the other.
struct Lane {
    start: u64,
    parts: Vec<(Phase, u64)>,
    /// Nobody can say how its time divides, so the parts are one.
    unsplit: bool,
}

/// What came before its own work, built, then tested, on the scale of the `whole` run in `cells`.
/// `None` without a start, because any place would be a guess.
fn laid(cost: &TargetCost, whole: u64, cells: u16) -> Option<Lane> {
    let (start, end) = place(cost, whole).filter(|_| whole > 0)?;
    let span = end.saturating_sub(start).max(1);
    let (phase, ms) = before(cost);
    // Less than a cell would be drawn as a whole one.
    let drawn = ms.saturating_mul(cells.into()) >= whole;
    let ms = if drawn { ms.min(start) } else { 0 };
    let mut parts = vec![(phase, ms)];
    let unsplit = match own(cost) {
        // The two are sums, so they fill the target's own time in their proportion.
        Own::Timed { built, tested } if built + tested > 0 => {
            let both = u128::from(built) + u128::from(tested);
            let built = (u128::from(span) * u128::from(built) / both) as u64;
            parts.extend([(Phase::Built, built), (Phase::Tested, span - built)]);
            false
        }
        own => {
            parts.push((Phase::Tested, span));
            own != Own::Tested
        }
    };
    Some(Lane {
        start: start - ms,
        parts,
        unsplit,
    })
}

/// Its time on the scale of the whole run.
pub(crate) fn of(t: &Theme, cost: &TargetCost, whole: u64, cells: u16) -> Vec<Span<'static>> {
    let Some(lane) = laid(cost, whole, cells) else {
        return vec![Span::raw(" ".repeat(usize::from(cells)))];
    };
    let drawn = bar::lane(t, lane.start, &lane.parts, whole, cells);
    match lane.unsplit {
        true => unsplit(t, drawn),
        false => drawn,
    }
}

/// The activities whose colours that bar has.
pub(crate) fn shows(cost: &TargetCost, whole: u64, cells: u16) -> Vec<Activity> {
    let lane = laid(cost, whole, cells).filter(|lane| !lane.unsplit);
    let parts = lane.map_or_else(Vec::new, |lane| lane.parts);
    let timed = parts.into_iter().filter(|(_, ms)| *ms > 0);
    timed.map(|(phase, _)| phase.activity()).collect()
}

/// The last part of the run, of which only the length is known.
pub(super) fn until_stopped(t: &Theme, took: u64, whole: u64, cells: u16) -> Vec<Span<'static>> {
    let start = whole.saturating_sub(took);
    unsplit(
        t,
        bar::lane(t, start, &[(Phase::Tested, took)], whole, cells),
    )
}

/// The same place for time that nobody can split.
fn unsplit(t: &Theme, lane: Vec<Span<'static>>) -> Vec<Span<'static>> {
    let drawn = |part: Span<'static>| match part.content.trim().is_empty() {
        true => part,
        false => t.span(Role::Measure, NO_PARTS.repeat(part.width())),
    };
    lane.into_iter().map(drawn).collect()
}

/// The whole run when it was stopped before it told what it did: what came before its work, as
/// far as that is known, then time that nobody can split.
pub(crate) fn untold(t: &Theme, parts: Option<&CommandParts>, cells: u16) -> Vec<Span<'static>> {
    let known = parts.map_or_else(Vec::new, |parts| bar::phases(t, parts, cells));
    let last = t.fill(Phase::Finished);
    let mut spans = known;
    spans.retain(|span| !span.content.starts_with(last));
    let taken: usize = spans.iter().map(Span::width).sum();
    let rest = usize::from(cells).saturating_sub(taken);
    if rest > 0 {
        spans.push(t.span(Role::Measure, NO_PARTS.repeat(rest)));
    }
    spans
}
