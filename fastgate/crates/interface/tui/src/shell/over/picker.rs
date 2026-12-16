//! The list of projects that `p` opens.

use crate::app::trail::{Picker, ProjectRow};
use crate::fmt;
use crate::pages::Side;
use crate::shell::layout::INDENT;
use crate::shell::put;
use crate::shell::table::select;
use crate::theme::{Role, Theme};
use crate::widgets::filled;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

pub(in crate::shell) fn draw(t: &Theme, picker: &Picker, buf: &mut Buffer, area: Rect) {
    let width = area.width.saturating_sub(INDENT + 1);
    let title = Line::from(vec![
        Span::styled("Which project?   ", t.bold()),
        t.span(Role::Text, picker.typed.clone()),
        t.span(Role::Accent, "▏"),
    ]);
    put(buf, area.x + INDENT, area.y, width, title);
    let list = Rect {
        y: area.y + 2,
        height: area.height.saturating_sub(2),
        ..area
    };
    let rows = picker.shown();
    if rows.is_empty() {
        let none = t.span(Role::Dim, "No project has this name.");
        put(buf, list.x + INDENT, list.y, width, Line::from(none));
        return;
    }
    list_of(t, &rows, picker.at, buf, list);
}

/// The rows around the marked one.
fn list_of(t: &Theme, rows: &[&ProjectRow], marked: usize, buf: &mut Buffer, list: Rect) {
    let width = list.width.saturating_sub(INDENT + 1);
    let names = rows.iter().map(|r| fmt::cells(&r.name)).max().unwrap_or(0);
    let names = u16::try_from(names).unwrap_or(0).clamp(12, width / 2);
    let height = usize::from(list.height);
    // One line counts the rest when not all fit.
    let fit = if rows.len() > height {
        height.saturating_sub(1)
    } else {
        height
    };
    let top = (marked + 1).saturating_sub(fit);
    for (y, (at, row)) in (list.y..).zip(rows.iter().enumerate().skip(top).take(fit)) {
        if at == marked {
            select(t, buf, Rect::new(list.x, y, list.width, 1));
        }
        put(buf, list.x + INDENT, y, width, line(t, row, names));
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

fn line(t: &Theme, row: &ProjectRow, names: u16) -> Line<'static> {
    let here = if row.here { "this folder" } else { "" };
    let mut line = filled(Line::raw(row.name.clone()), names, Side::Left);
    line.push_span(t.span(Role::Dim, format!("  {here:<11}  ")));
    let runs = fmt::count(row.runs, "run", "runs");
    line.push_span(Span::raw(format!("{runs:>10}")));
    line.push_span(t.span(Role::Dim, format!("    {}", row.last)));
    line
}
