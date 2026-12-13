//! The columns and the cells of the list.

use super::row::Row;
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::causes::{file, state};
use crate::pages::{Column, Section};
use crate::say;
use crate::theme::Role;
use crate::widgets::dash;
use ratatui::text::{Line, Span};

/// They are counted since the cause was first met, whatever the time range.
pub(super) const RUNS: &str = "Runs ever";

pub(super) fn sections(cx: &Cx<'_>) -> Vec<Section> {
    let mut columns = vec![
        Column::left("Now", 12),
        Column::left("Since", 9),
        Column::rest("Cause"),
    ];
    let (place, file) = match cx.width {
        Width::Wide => (24, 20),
        _ => (19, 16),
    };
    match cx.width {
        Width::Compact => columns.push(Column::left("Project", 9)),
        _ => columns.extend([
            Column::left("Where", place),
            Column::left("File", file),
            Column::right(RUNS, 9),
        ]),
    }
    columns.push(Column::right("Last", 6));
    vec![Section::list(columns)]
}

pub(super) fn cells(cx: &Cx<'_>, row: &Row, widths: &[u16]) -> Vec<Line<'static>> {
    let t = cx.theme;
    let newest = row.cause.newest();
    let (sign, word, role) = state(row.cause.now());
    let cause = match say::cause::line(&newest.cause) {
        Some(text) => Span::raw(text),
        None => t.span(Role::Dim, "no reason was kept"),
    };
    let mut cells = vec![
        Line::from(t.span(role, format!("{sign} {word}"))),
        since(cx, row),
        Line::from(cause),
    ];
    let project = row.project(cx);
    if cx.width == Width::Compact {
        cells.push(Line::raw(project));
    } else {
        let room = |at: usize| usize::from(widths.get(at).copied().unwrap_or_default());
        let targets = row.cause.parts.len();
        let places = [
            format!("{project} · {}", row.target()),
            format!("{project} · {targets} targets"),
        ];
        cells.push(Line::raw(say::fitting(&places, room(3))));
        cells.push(match short(row, room(4)) {
            Some(file) => Line::raw(file),
            None => Line::from(dash(t)),
        });
        let (runs, exact) = row.cause.runs();
        let more = if exact { "" } else { "+" };
        let runs = fmt::number(u64::from(runs));
        cells.push(Line::raw(format!("{runs}{more}")));
    }
    cells.push(Line::raw(cx.facts.time.short(newest.last_ms)));
    cells
}

/// When it was first met: the time of today, else the day.
pub(super) fn first(cx: &Cx<'_>, row: &Row) -> String {
    let (time, ms) = (&cx.facts.time, row.cause.earliest().first_ms);
    let day = match time.age(ms) {
        Some(0) => time.clock(ms),
        _ => time.date(ms),
    };
    day.unwrap_or_else(|| time.when(ms))
}

/// `new 13:12` when today is the first time, else the time or the day alone.
fn since(cx: &Cx<'_>, row: &Row) -> Line<'static> {
    let day = first(cx, row);
    if row.fresh {
        let new = Span::styled("new ", cx.theme.bold());
        return Line::from(vec![new, Span::raw(day)]);
    }
    Line::raw(day)
}

/// `tests/projects.rs:118`: the file and the line, with as many of its folders as fit. A file that
/// stops several targets can be broken in more lines than one, so it has none.
fn short(row: &Row, room: usize) -> Option<String> {
    let place = row.cause.newest().location.as_deref()?;
    let place = match row.cause.parts.len() {
        1 => say::cause::place(place),
        _ => file(place),
    };
    let folders = place.match_indices(['/', '\\']).map(|(at, _)| at + 1);
    let mut ends = std::iter::once(0).chain(folders).map(|at| &place[at..]);
    if let Some(fits) = ends.find(|end| fmt::cells(end) <= room) {
        return Some(fits.to_owned());
    }
    let name = place.rsplit(['/', '\\']).next().unwrap_or(place);
    let alone = name.rsplit_once(':').map_or(name, |(name, _)| name);
    Some(say::tail(alone, room))
}
