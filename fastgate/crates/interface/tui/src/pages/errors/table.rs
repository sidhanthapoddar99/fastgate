//! The columns and the cells of the list.

use super::row::Row;
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::causes::{file, state};
use crate::pages::{Column, Section};
use crate::say;
use crate::theme::Role;
use crate::widgets::{dash, dotted};
use ratatui::style::Style;
use fastgate_status::FailureCause;
use ratatui::text::{Line, Span};

/// They are counted since the cause was first met, whatever the time range.
pub(super) const RUNS: &str = "Runs ever";

pub(super) fn sections(cx: &Cx<'_>, rows: &[Row]) -> Vec<Section> {
    vec![Section::new(Some("Causes".into()), true, columns(cx, rows))]
}

/// The longest name after its dot, so no project is cut, and not more than a third of the list.
fn project(cx: &Cx<'_>, rows: &[Row]) -> u16 {
    let longest = rows.iter().map(|row| fmt::cells(&row.project(cx))).max();
    let project = u16::try_from(longest.unwrap_or(7) + 2).unwrap_or(u16::MAX);
    project.clamp(9, (cx.list / 3).max(9))
}

fn columns(cx: &Cx<'_>, rows: &[Row]) -> Vec<Column> {
    let project = project(cx, rows);
    if cx.narrow() {
        // Beside the detail, which says the state in words, where it lies and how often.
        return vec![
            Column::left("", 1),
            Column::left("Since", 9),
            Column::rest("Cause"),
            Column::left("Project", project),
            Column::right("Last", 6),
        ];
    }
    let mut columns = vec![
        Column::left("Now", 12),
        Column::left("Since", 9),
        Column::rest("Cause"),
    ];
    let (place, file) = match cx.width {
        Width::Wide => (26, 20),
        _ => (21, 16),
    };
    match cx.width {
        Width::Compact => columns.push(Column::left("Project", project)),
        _ => columns.extend([
            Column::left("Where", place),
            Column::left("File", file),
            Column::right(RUNS, 9),
        ]),
    }
    columns.push(Column::right("Last", 6));
    columns
}

pub(super) fn cells(cx: &Cx<'_>, row: &Row, widths: &[u16], several: bool) -> Vec<Line<'static>> {
    let t = cx.theme;
    let newest = row.cause.newest();
    let (sign, word, role) = state(row.cause.now());
    let cause = cause(cx, newest);
    let project = row.project(cx);
    let dot = Some(t.project(&newest.project));
    let last = Line::raw(cx.facts.time.short(newest.last_ms));
    if cx.narrow() {
        return vec![
            Line::from(t.span(role, sign)),
            since(cx, row),
            cause,
            dotted(dot, project),
            last,
        ];
    }
    let mut cells = vec![
        Line::from(t.span(role, format!("{sign} {word}"))),
        since(cx, row),
        cause,
    ];
    if cx.width == Width::Compact {
        cells.push(dotted(dot, project));
    } else {
        let project = several.then_some((project, dot));
        cells.extend(placed(cx, row, project, widths));
    }
    cells.push(last);
    cells
}

/// `assertion: create returns 201 · create_returns_201`: what went wrong in one short line with
/// every long value folded, then the test it went wrong in. The detail has the whole message.
fn cause(cx: &Cx<'_>, cause: &FailureCause) -> Line<'static> {
    let t = cx.theme;
    let Some(said) = say::cause::said(&say::cause::cause(cause)) else {
        return Line::from(t.span(Role::Dim, "no reason was kept"));
    };
    let mut line = Line::raw(said);
    if let Some(test) = cause.cases.first() {
        let test = say::cause::short_test(test);
        line.push_span(t.span(Role::Dim, format!(" · {test}")));
    }
    line
}

/// Where it lies, its file and how often it was met, for a list with room for them. The project
/// stands before the target only where the list shows more than one.
fn placed(
    cx: &Cx<'_>,
    row: &Row,
    project: Option<(String, Option<Style>)>,
    widths: &[u16],
) -> [Line<'static>; 3] {
    let room = |at: usize| usize::from(widths.get(at).copied().unwrap_or_default());
    let targets = row.cause.parts.len();
    let named = |text: String| match &project {
        Some((project, _)) => format!("{project} · {text}"),
        None => text,
    };
    let places = [named(row.target()), named(format!("{targets} targets"))];
    let dots = if project.is_some() { 2 } else { 0 };
    let place = say::fitting(&places, room(3).saturating_sub(dots));
    let place = match project {
        Some((_, dot)) => dotted(dot, place),
        None => Line::raw(place),
    };
    let file = match short(row, room(4)) {
        Some(file) => Line::raw(file),
        None => Line::from(dash(cx.theme)),
    };
    let (runs, exact) = row.cause.runs();
    let more = if exact { "" } else { "+" };
    let runs = fmt::number(u64::from(runs));
    [place, file, Line::raw(format!("{runs}{more}"))]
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
