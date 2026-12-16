//! One bar for each day, or for each week of a month: as long as that day's usual run, and split
//! as its time was. A mark shows where the time before ended, so a longer day sticks out.

use super::super::rows::{Bar, Row};
use crate::cx::Cx;
use crate::fmt;
use crate::model::totals::{Range, Split};
use crate::pages::Side;
use crate::theme::{Role, Theme};
use crate::widgets::{bar, filled};
use ratatui::text::{Line, Span};

/// The name and the time stand before the bar.
const BEFORE: u16 = 17;
const NOT_KNOWN: &str = "╌";

/// The head, and one line for each bar.
pub(super) fn block(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let cells = width.saturating_sub(BEFORE);
    let times = row.bars.iter().filter_map(|b| b.usual);
    let longest = times.chain(row.speed.before).max().unwrap_or(0);
    let length = |ms: u64| {
        let share = ms as f64 / longest.max(1) as f64;
        ((share * f64::from(cells)).round() as u16).clamp(1, cells.max(1))
    };
    let mark = row.speed.before.map(length);
    let mut lines = vec![head(cx, mark, width)];
    lines.extend(row.bars.iter().map(|b| one(t, row, b, length)));
    lines
}

fn head(cx: &Cx<'_>, mark: Option<u16>, width: u16) -> Line<'static> {
    let t = cx.theme;
    let (each, before) = match cx.scope.range {
        Range::Today => ("Each day", "the day before"),
        Range::Week => ("Each day", "the week before"),
        Range::Month => ("Each week", "30 days before"),
    };
    let mut line = filled(Line::from(t.span(Role::Dim, each)), BEFORE, Side::Left);
    let Some(mark) = mark else {
        return line;
    };
    // The mark stands over the last cell of the time before, and its name where there is room.
    let room = usize::from(mark.saturating_sub(1));
    let name = fmt::cells(before) + 1;
    let sign = Span::styled("▾", t.bold());
    if name <= room {
        line.push_span(Span::raw(" ".repeat(room - name)));
        line.push_span(t.span(Role::Dim, format!("{before} ")));
        line.push_span(sign);
    } else if usize::from(width - BEFORE) > room + 1 + name {
        line.push_span(Span::raw(" ".repeat(room)));
        line.push_span(sign);
        line.push_span(t.span(Role::Dim, format!(" {before}")));
    } else {
        line.push_span(Span::raw(" ".repeat(room)));
        line.push_span(sign);
    }
    line
}

fn one(t: &Theme, row: &Row, day: &Bar, length: impl Fn(u64) -> u16) -> Line<'static> {
    let name = Line::raw(day.name.clone());
    let mut line = filled(name, 6, Side::Left);
    line.push_span(Span::raw("  "));
    let Some(usual) = day.usual else {
        let why = match (day.totals.runs, day.totals.reused) {
            (0, 0) if day.too_early => "before fastgate counted",
            (0, 0) => "did not run",
            (0, _) => "every pass was reused",
            _ => "no whole run passed",
        };
        line.push_span(t.span(Role::Dim, format!("{:>7}  {why}", "—")));
        return line;
    };
    line.push_span(Span::raw(format!("{:>7}  ", fmt::took(usual))));
    let sums = &day.totals;
    let cells = length(usual);
    if !row.is_test() {
        line.push_span(t.span(Role::Measure, t.bar().repeat(usize::from(cells))));
        return line;
    }
    let Some(s) = Split::of(sums) else {
        line.push_span(Span::styled(NOT_KNOWN.repeat(usize::from(cells)), t.rail()));
        return line;
    };
    line.spans
        .extend(bar::split(t, s.built, s.tested, s.whole(), cells));
    line
}
