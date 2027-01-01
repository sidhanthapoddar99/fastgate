//! Bars. One value as a thin line over a rail, parts of a whole side by side, a run past its
//! usual time, the parts of a run, and the lane of a time line.

use crate::fmt::{self, UNKNOWN, share_out};
use crate::theme::{Phase, Role, Theme};
use fastgate_status::CommandParts;
use ratatui::style::Style;
use ratatui::text::Span;
use std::ops::Range;

mod allowed;

pub(crate) use allowed::allowed;

const LINE: &str = "━";
/// Half a cell of a thin line, so a small share still shows.
const HALF: &str = "╸";
const RAIL: &str = "─";
const NOT_KNOWN: &str = "╌";
const PAST: &str = "!";

fn run(style: Style, glyph: &str, cells: usize) -> Span<'static> {
    Span::styled(glyph.repeat(cells), style)
}

/// Without the empty ones, so a line holds only what shows.
fn shown(spans: Vec<Span<'static>>) -> Vec<Span<'static>> {
    spans
        .into_iter()
        .filter(|s| !s.content.is_empty())
        .collect()
}

/// A thin line over a rail. Anything above 0 shows, and only all of it fills the last cell.
/// `None` gives `unknown╌╌`.
pub(crate) fn bar(t: &Theme, share: Option<f64>, cells: u16) -> Vec<Span<'static>> {
    let Some(share) = share.filter(|s| s.is_finite()) else {
        let cells = usize::from(cells);
        let word = fmt::fit(UNKNOWN, cells);
        let rest = cells - fmt::cells(&word);
        return shown(vec![
            t.span(Role::Dim, word),
            run(t.rail(), NOT_KNOWN, rest),
        ]);
    };
    parts(t, &[(share, t.style(Role::Measure))], cells)
}

/// Shares of one whole side by side, each in its own colour, and the rail for the rest. Each
/// share above 0 shows at least half a cell.
pub(crate) fn parts(t: &Theme, shares: &[(f64, Style)], cells: u16) -> Vec<Span<'static>> {
    let halves = usize::from(cells) * 2;
    // Almost all is not all: the last half cell stays empty until the shares make the whole.
    let whole: f64 = shares.iter().map(|(s, _)| s.clamp(0.0, 1.0)).sum();
    let most = halves.saturating_sub(usize::from(whole < 1.0));
    let mut spans = Vec::new();
    let mut used = 0;
    for (share, style) in shares {
        let share = share.clamp(0.0, 1.0);
        let mut n = (share * halves as f64).round() as usize;
        n = n
            .max(usize::from(share > 0.0))
            .min(most.saturating_sub(used));
        // A half cell is drawn only at the end of the whole line, where nothing follows it.
        let (full, half) = (n / 2, n % 2);
        let mut text = LINE.repeat(full);
        if half == 1 {
            text.push_str(HALF);
        }
        spans.push(Span::styled(text, *style));
        used += (full + half) * 2;
    }
    let rest = (halves.saturating_sub(used)) / 2;
    spans.push(run(t.track(), RAIL, rest));
    shown(spans)
}

/// Against the usual time, in the colour of a run that goes on, with `!` past it: then the whole
/// bar is the time so far. `None`: spaces, because there is nothing to measure against.
pub(crate) fn against(
    t: &Theme,
    now_ms: u64,
    usual_ms: Option<u64>,
    cells: u16,
) -> Vec<Span<'static>> {
    let Some(usual) = usual_ms.filter(|u| *u > 0) else {
        return shown(vec![Span::raw(" ".repeat(usize::from(cells)))]);
    };
    if now_ms <= usual {
        return parts(
            t,
            &[(now_ms as f64 / usual as f64, t.style(Role::Info))],
            cells,
        );
    }
    let cells = usize::from(cells);
    if cells == 0 {
        return Vec::new();
    }
    let within = (usual as f64 / now_ms as f64 * cells as f64) as usize;
    let within = within.min(cells.saturating_sub(1));
    // Past its usual time the line goes on in the colour of slower, and one sign says so.
    shown(vec![
        run(t.style(Role::Info), LINE, within),
        run(t.past(), LINE, cells - within - 1),
        run(t.past(), PAST, 1),
    ])
}

/// A time on the scale of `most`, with `│` where the usual one ends. Any time shows.
pub(crate) fn marked(
    t: &Theme,
    role: Role,
    (ms, usual_ms): (u64, Option<u64>),
    most: u64,
    cells: usize,
) -> Vec<Span<'static>> {
    let filled = |ms: u64| ((ms as f64 / most.max(1) as f64) * cells as f64).round() as usize;
    let length = match ms {
        0 => 0,
        ms => filled(ms).clamp(1, cells.max(1)),
    };
    let mark = usual_ms.map(filled).filter(|at| *at < cells);
    let cell = |at: usize| match (at < length, mark == Some(at)) {
        (_, true) => t.span(Role::Text, "│"),
        (true, false) => t.span(role, LINE),
        (false, false) => Span::styled(RAIL, t.track()),
    };
    (0..cells).map(cell).collect()
}

/// Whole cells per part by largest remainder. They add up to `cells`, and 1 % or more gets a
/// cell, which the widest part gives. All 0 when there is nothing to split.
pub(crate) fn allot(parts: &[u64], cells: u16) -> Vec<u16> {
    let mut out: Vec<u16> = share_out(parts, u64::from(cells))
        .into_iter()
        .map(|n| u16::try_from(n).unwrap_or(cells))
        .collect();
    let whole: u128 = parts.iter().map(|p| u128::from(*p)).sum();
    for (i, part) in parts.iter().enumerate() {
        let counts = whole > 0 && u128::from(*part) * 100 >= whole;
        if counts && out[i] == 0 {
            let widest = (0..out.len()).max_by_key(|w| out[*w]).unwrap_or(i);
            if out[widest] > 1 {
                out[widest] -= 1;
                out[i] = 1;
            }
        }
    }
    out
}

/// The five parts of a command as one bar.
pub(crate) fn phases(t: &Theme, parts: &CommandParts, cells: u16) -> Vec<Span<'static>> {
    let sizes = Phase::ALL.map(|phase| phase.of(parts));
    if sizes.iter().all(|s| *s == 0) {
        return shown(vec![run(t.rail(), RAIL, usize::from(cells))]);
    }
    let spans = Phase::ALL.into_iter().zip(allot(&sizes, cells));
    shown(
        spans
            .map(|(p, n)| run(t.phase(p), t.fill(p), usize::from(n)))
            .collect(),
    )
}

/// The cells of each part that took any time, in their order on a scale of `whole`. Each has at
/// least one, however short it was, and the ones beside it give it.
pub(crate) fn places(parts: &CommandParts, whole: u64, cells: u16) -> Vec<(Phase, Range<u16>)> {
    let sizes = Phase::ALL.map(|phase| (phase, phase.of(parts)));
    let sum = sizes.iter().map(|(_, ms)| ms).sum::<u64>();
    let scale = whole.max(sum).max(1) as f64;
    let (mut from, mut until) = (0, 0);
    let mut places = Vec::new();
    for (phase, ms) in sizes.into_iter().filter(|(_, ms)| *ms > 0) {
        until += ms;
        let to = (until as f64 / scale * f64::from(cells)).round() as u16;
        places.push((phase, from..to.max(from + 1)));
        from = to.max(from + 1);
    }
    let mut limit = cells;
    for (_, place) in places.iter_mut().rev() {
        let end = place.end.min(limit);
        *place = place.start.min(end.saturating_sub(1))..end;
        limit = place.start;
    }
    places
}

/// The parts of a run in those places.
pub(crate) fn placed(t: &Theme, places: &[(Phase, Range<u16>)]) -> Vec<Span<'static>> {
    let drawn = places
        .iter()
        .map(|(p, at)| run(t.phase(*p), t.fill(*p), at.len()));
    shown(drawn.collect())
}

/// Built and tested of `whole`, the rest as rail.
pub(crate) fn split(
    t: &Theme,
    built: u64,
    tested: u64,
    whole: u64,
    cells: u16,
) -> Vec<Span<'static>> {
    let rest = whole.saturating_sub(built.saturating_add(tested));
    let sizes = allot(&[built, tested, rest], cells);
    if sizes.iter().all(|s| *s == 0) {
        return shown(vec![run(t.rail(), RAIL, usize::from(cells))]);
    }
    let part = |p: Phase, n: u16| run(t.phase(p), t.fill(p), usize::from(n));
    shown(vec![
        part(Phase::Built, sizes[0]),
        part(Phase::Tested, sizes[1]),
        run(t.rail(), RAIL, usize::from(sizes[2])),
    ])
}

/// One row of a time line: each part from its start, both in ms, on a scale of `whole`. A part
/// that took any time has at least one cell.
pub(crate) fn lane(
    t: &Theme,
    start: u64,
    parts: &[(Phase, u64)],
    whole: u64,
    cells: u16,
) -> Vec<Span<'static>> {
    let width = usize::from(cells);
    let mut row: Vec<Option<Phase>> = vec![None; width];
    let at = |ms: u64| (ms as f64 / whole.max(1) as f64 * width as f64).round() as usize;
    let (mut from_ms, mut last) = (start, None);
    for (phase, ms) in parts.iter().filter(|(_, ms)| *ms > 0 && width > 0) {
        let to_ms = from_ms.saturating_add(*ms);
        let mut from = at(from_ms).min(width - 1);
        let to = at(to_ms).clamp(from + 1, width);
        // The part before it was shorter than a cell: leave it that cell.
        if last == Some(from) && to > from + 1 {
            from += 1;
        }
        row[from..to].fill(Some(*phase));
        (from_ms, last) = (to_ms, Some(to - 1));
    }
    row.chunk_by(|a, b| a == b)
        .map(|same| match same[0] {
            Some(p) => run(t.phase(p), t.fill(p), same.len()),
            None => Span::raw(" ".repeat(same.len())),
        })
        .collect()
}

#[cfg(test)]
mod tests;
