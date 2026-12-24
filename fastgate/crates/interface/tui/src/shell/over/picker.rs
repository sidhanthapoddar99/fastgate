//! The open list of projects, of exports or of versions.

use crate::app::trail::{Picker, Row};
use crate::fmt;
use crate::pages::Side;
use crate::shell::layout::INDENT;
use crate::shell::put;
use crate::theme::{Role, Theme};
use crate::widgets::filled;
use crate::widgets::highlight::{self, Why};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};

/// `under`: the place of the row under the mouse.
pub(in crate::shell) fn draw(
    t: &Theme,
    (picker, under): (&Picker, Option<usize>),
    buf: &mut Buffer,
    area: Rect,
) {
    let width = area.width.saturating_sub(INDENT + 1);
    let title = Line::from(vec![
        Span::styled(format!("{}   ", picker.of.title()), t.bold()),
        t.span(Role::Text, picker.typed.clone()),
        t.span(Role::Accent, "▏"),
    ]);
    put(buf, area.x + INDENT, area.y, width, title);
    let list = list_area(area);
    let rows = picker.shown();
    if rows.is_empty() {
        let typed = picker.typed_zip().map(|_| "Enter reads this export.");
        let none = t.span(Role::Dim, typed.unwrap_or(picker.of.none()));
        put(buf, list.x + INDENT, list.y, width, Line::from(none));
        return;
    }
    list_of(t, &rows, (picker.at, under), buf, list);
}

/// Where the list stands in the picker's `area`: under its title and an empty line.
fn list_area(area: Rect) -> Rect {
    Rect {
        y: area.y + 2,
        height: area.height.saturating_sub(2),
        ..area
    }
}

/// The first row in view and how many rows fit, of `rows` with the one at `marked` in view in
/// `height` lines. One line counts the rest when not all fit.
fn window(rows: usize, marked: usize, height: u16) -> (usize, usize) {
    let height = usize::from(height);
    let fit = if rows > height {
        height.saturating_sub(1)
    } else {
        height
    };
    ((marked + 1).saturating_sub(fit), fit)
}

/// The place among the shown rows of the row drawn at `at`, in the picker drawn in `area`.
pub(crate) fn row_at(picker: &Picker, area: Rect, at: Position) -> Option<usize> {
    let list = list_area(area);
    if !list.contains(at) {
        return None;
    }
    let (top, fit) = window(picker.shown().len(), picker.at, list.height);
    let line = usize::from(at.y - list.y);
    (line < fit)
        .then_some(top + line)
        .filter(|row| *row < picker.shown().len())
}

/// The rows around the marked one.
fn list_of(
    t: &Theme,
    rows: &[&Row],
    (marked, under): (usize, Option<usize>),
    buf: &mut Buffer,
    list: Rect,
) {
    let width = list.width.saturating_sub(INDENT + 1);
    let names = rows.iter().map(|r| fmt::cells(&r.name)).max().unwrap_or(0);
    let names = u16::try_from(names).unwrap_or(0).clamp(12, width / 2);
    let counted = rows.iter().any(|row| row.runs.is_some());
    let (top, fit) = window(rows.len(), marked, list.height);
    for (y, (at, row)) in (list.y..).zip(rows.iter().enumerate().skip(top).take(fit)) {
        if let Some(why) = Why::of(at, Some(marked), under) {
            highlight::row(t, buf, Rect::new(list.x, y, list.width, 1), why);
        }
        put(
            buf,
            list.x + INDENT,
            y,
            width,
            line(t, row, (names, counted)),
        );
    }
    if rows.len() > fit {
        let hidden = fmt::number((rows.len() - fit) as u64);
        let more = t.span(Role::Dim, format!("… {hidden} more, type to narrow"));
        put(
            buf,
            list.x + INDENT,
            list.bottom() - 1,
            width,
            Line::from(more),
        );
    }
}

/// `counted`: the list has rows that count runs, so each keeps the room for them.
fn line(t: &Theme, row: &Row, (names, counted): (u16, bool)) -> Line<'static> {
    if !counted {
        let mut line = filled(Line::raw(row.name.clone()), names, Side::Left);
        line.push_span(t.span(Role::Dim, format!("    {}", row.last)));
        return line;
    }
    let here = if row.here { "this folder" } else { "" };
    let mut line = filled(Line::raw(row.name.clone()), names, Side::Left);
    line.push_span(t.span(Role::Dim, format!("  {here:<11}  ")));
    let runs = row.runs.map(|runs| fmt::count(runs, "run", "runs"));
    let runs = runs.unwrap_or_default();
    line.push_span(Span::raw(format!("{runs:>10}")));
    line.push_span(t.span(Role::Dim, format!("    {}", row.last)));
    line
}
