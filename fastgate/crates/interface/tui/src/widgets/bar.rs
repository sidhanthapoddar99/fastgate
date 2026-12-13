//! Bars. One value over a rail, past its limit, the parts of a run, and the lane of a time line.

use crate::fmt::{self, UNKNOWN, share_out};
use crate::theme::{Phase, Role, Theme};
use fastgate_status::CommandParts;
use ratatui::style::Style;
use ratatui::text::Span;

const EIGHTHS: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
const FULL: &str = "█";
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

/// Eighth blocks over a thin rail. Anything above 0 shows, and only all of it fills the last
/// eighth. `None` gives `unknown╌╌`.
pub(crate) fn bar(t: &Theme, share: Option<f64>, cells: u16) -> Vec<Span<'static>> {
    let cells = usize::from(cells);
    let Some(share) = share.filter(|s| s.is_finite()) else {
        let word = fmt::fit(UNKNOWN, cells);
        let rest = cells - fmt::cells(&word);
        return shown(vec![
            t.span(Role::Dim, word),
            run(t.rail(), NOT_KNOWN, rest),
        ]);
    };
    let whole = cells * 8;
    let filled = (share.clamp(0.0, 1.0) * whole as f64) as usize;
    let filled = filled.max(usize::from(share > 0.0)).min(whole);
    let (full, part) = (filled / 8, EIGHTHS[filled % 8]);
    let rest = cells - full - usize::from(!part.is_empty());
    let mut text = FULL.repeat(full);
    text.push_str(part);
    shown(vec![t.span(Role::Measure, text), run(t.rail(), RAIL, rest)])
}

/// Against the usual time, with `!` past it: then the whole bar is the time so far. `None`:
/// spaces, because there is nothing to measure against.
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
        return bar(t, Some(now_ms as f64 / usual as f64), cells);
    }
    let cells = usize::from(cells);
    let within = (usual as f64 / now_ms as f64 * cells as f64) as usize;
    let within = within.min(cells.saturating_sub(1));
    shown(vec![
        run(t.style(Role::Measure), FULL, within),
        run(t.past(), PAST, cells - within),
    ])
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
    let sizes = [
        parts.waited_ms,
        parts.ready_ms,
        parts.built_ms,
        parts.tested_ms,
        parts.finished_ms,
    ];
    if sizes.iter().all(|s| *s == 0) {
        return shown(vec![run(t.rail(), RAIL, usize::from(cells))]);
    }
    let spans = Phase::ALL.into_iter().zip(allot(&sizes, cells));
    shown(
        spans
            .map(|(p, n)| run(t.phase(p), p.glyph(), usize::from(n)))
            .collect(),
    )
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
    let part = |p: Phase, n: u16| run(t.phase(p), p.glyph(), usize::from(n));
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
            Some(p) => run(t.phase(p), p.glyph(), same.len()),
            None => Span::raw(" ".repeat(same.len())),
        })
        .collect()
}

#[cfg(test)]
mod tests;
