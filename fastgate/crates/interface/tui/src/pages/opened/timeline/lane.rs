//! One target on the time line of its run.

use crate::theme::{Phase, Role, Theme};
use crate::widgets::bar;
use fastgate_status::{CommandParts, Part, TargetCost};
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

/// The part of its time before its first own build or test, and what it did then. One build can
/// serve several targets: all of them wait for it, and only the first says how long it took.
pub(crate) fn before(cost: &TargetCost) -> (Phase, u64) {
    let own = cost
        .end_ms
        .zip(cost.start_ms)
        .map(|(e, s)| e.saturating_sub(s));
    let ms = own.map_or(0, |own| cost.wall_ms.saturating_sub(own));
    let shared = cost
        .phases
        .read()
        .is_some_and(|p| p.build_ms.is_none() && p.test_ms.is_some() && p.lock_wait_ms.is_some());
    (if shared { Phase::Waited } else { Phase::Ready }, ms)
}

/// Its time on the scale of the whole run: what came before its own work, built, then tested. A
/// check only tests. Without a start there is no bar, because any place would be a guess.
pub(crate) fn of(t: &Theme, cost: &TargetCost, whole: u64, cells: u16) -> Vec<Span<'static>> {
    let Some((start, end)) = place(cost, whole) else {
        return vec![Span::raw(" ".repeat(usize::from(cells)))];
    };
    if whole == 0 {
        return vec![Span::raw(" ".repeat(usize::from(cells)))];
    }
    let span = end.saturating_sub(start).max(1);
    let (phase, ms) = before(cost);
    // Less than a cell would be drawn as a whole one.
    let drawn = ms.saturating_mul(cells.into()) >= whole;
    let ms = if drawn { ms.min(start) } else { 0 };
    let (start, first) = (start - ms, (phase, ms));
    let tested = [first, (Phase::Tested, span)];
    if cost.kind != "test" {
        return bar::lane(t, start, &tested, whole, cells);
    }
    let timed = cost.phases.read().map(|p| match (p.build_ms, p.test_ms) {
        // It named no phase, as a plain command does. Its time counts as testing.
        (None, None) => (0, 1),
        (built, tested) => {
            let built = built.unwrap_or(0);
            (built, built + tested.unwrap_or(0))
        }
    });
    match timed {
        Some((built, both @ 1..)) => {
            // The two are sums, so they fill the target's own time in their proportion.
            let built = (u128::from(span) * u128::from(built) / u128::from(both)) as u64;
            let parts = [first, (Phase::Built, built), (Phase::Tested, span - built)];
            bar::lane(t, start, &parts, whole, cells)
        }
        _ => unsplit(t, bar::lane(t, start, &tested, whole, cells)),
    }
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

/// Whether the target says how long it built and how long it tested.
pub(crate) fn timed(cost: &TargetCost) -> bool {
    matches!(&cost.phases, Part::Read(p) if p.build_ms.is_some() || p.test_ms.is_some())
}
