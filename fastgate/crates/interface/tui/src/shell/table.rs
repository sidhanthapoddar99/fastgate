//! The table: which lines it has in a given height, and drawing them. Only the rows on the
//! screen are built.

use crate::app::{App, Shown};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Column, Section};
use crate::shell::layout::{Body, INDENT, widths};
use crate::shell::{lines_at, put};
use crate::theme::{Role, Theme};
use crate::widgets::filled;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

/// One line of the table. Sections and rows by their places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Piece {
    Blank,
    Title(usize),
    Head(usize),
    /// A place among the listed rows.
    Row(usize),
    /// "… 5 more, 2 above".
    More {
        below: usize,
        above: usize,
    },
}

#[derive(Debug, Default)]
pub(crate) struct Plan {
    pub(crate) lines: Vec<Piece>,
    /// The first visible row of those that scroll.
    pub(crate) top: usize,
}

impl Plan {
    /// How many rows it shows.
    pub(crate) fn rows(&self) -> usize {
        let row = |p: &&Piece| matches!(p, Piece::Row(_));
        self.lines.iter().filter(row).count()
    }
}

/// The lines of the listed rows in `height`. `groups` has the section of each. When not all fit,
/// the list moves only as far as the selected row needs, and a last line counts the rest.
pub(crate) fn plan(
    sections: &[Section],
    groups: &[usize],
    height: u16,
    selected: Option<usize>,
    top: usize,
) -> Plan {
    let height = usize::from(height);
    let all: Vec<usize> = (0..groups.len()).collect();
    let whole = pieces(sections, groups, &all, true);
    if whole.len() <= height {
        return Plan {
            lines: whole,
            top: 0,
        };
    }
    let pinned = |row: &usize| sections.get(groups[*row]).is_some_and(|s| s.pinned);
    let (kept, free): (Vec<usize>, Vec<usize>) = all.into_iter().partition(pinned);
    let kept = pieces(sections, groups, &kept, false);
    let list = Scrolled {
        sections,
        groups,
        rows: &free,
        room: height.saturating_sub(kept.len() + 1),
    };
    let top = list.top(top, selected);
    let mut lines = list.window(top);
    let shown = lines.iter().filter(|p| matches!(p, Piece::Row(_))).count();
    if height > kept.len() {
        lines.push(Piece::More {
            below: free.len() - top - shown,
            above: top,
        });
    }
    lines.extend(kept);
    lines.truncate(height);
    Plan { lines, top }
}

/// The rows that move, in the lines that are free for them.
struct Scrolled<'a> {
    sections: &'a [Section],
    groups: &'a [usize],
    rows: &'a [usize],
    room: usize,
}

impl Scrolled<'_> {
    /// The lines from the row at `top` on, as many as there is room for.
    fn window(&self, top: usize) -> Vec<Piece> {
        let end = (top + self.room).min(self.rows.len());
        let mut lines = pieces(self.sections, self.groups, &self.rows[top..end], true);
        lines.truncate(self.room);
        // A head with no row under it says nothing.
        while lines.last().is_some_and(|p| !matches!(p, Piece::Row(_))) {
            lines.pop();
        }
        lines
    }

    /// The last row in view from this top.
    fn last(&self, top: usize) -> Option<usize> {
        match self.window(top).last() {
            Some(Piece::Row(row)) => Some(*row),
            _ => None,
        }
    }

    /// Moves the top only as far as the selected row needs.
    fn top(&self, before: usize, selected: Option<usize>) -> usize {
        let mut top = before.min(self.rows.len().saturating_sub(1));
        if let Some(at) = selected.and_then(|s| self.rows.iter().position(|r| *r == s)) {
            // The selected row is at most one screen under the top.
            top = top.min(at).max(at.saturating_sub(self.room));
            while top < at && self.last(top).is_none_or(|row| row < self.rows[at]) {
                top += 1;
            }
        }
        // After rows went away, the list moves back up as long as its end stays in view.
        while top > 0 && self.last(top - 1) == self.rows.last().copied() {
            top -= 1;
        }
        top
    }
}

/// Every line of these rows, each section under its title and head. `first`: they stand at the
/// top of the table, where no blank row is needed.
fn pieces(sections: &[Section], groups: &[usize], rows: &[usize], first: bool) -> Vec<Piece> {
    let mut lines = Vec::new();
    let mut open = None;
    for row in rows {
        let group = groups[*row];
        if open != Some(group) {
            open = Some(group);
            if let Some(section) = sections.get(group) {
                let headed = section.title.is_some() || section.head;
                if headed && !(first && lines.is_empty()) {
                    lines.push(Piece::Blank);
                }
                if section.title.is_some() {
                    lines.push(Piece::Title(group));
                }
                if section.head {
                    lines.push(Piece::Head(group));
                }
            }
        }
        lines.push(Piece::Row(*row));
    }
    lines
}

pub(super) fn draw(app: &App, cx: &Cx<'_>, body: &Body, buf: &mut Buffer) {
    let Some(shown) = &app.shown else {
        return;
    };
    let t = cx.theme;
    let area = body.table;
    let inner = area.width.saturating_sub(INDENT + 1);
    if shown.rows.is_empty() {
        let lines = without_rows(app, cx, shown);
        return lines_at(buf, area, INDENT, lines);
    }
    for (y, piece) in (area.y..area.bottom()).zip(&body.plan.lines) {
        let section = |at: usize| &shown.sections[at];
        let line = match *piece {
            Piece::Blank => continue,
            Piece::Title(at) => {
                let title = section(at).title.clone().unwrap_or_default();
                Line::from(Span::styled(title, t.bold()))
            }
            Piece::Head(at) => head(t, &section(at).columns, inner, app.sorted()),
            Piece::Row(row) => {
                let at = shown.rows[row];
                let columns = &section(shown.group_of(row)).columns;
                let widths = widths(columns, inner);
                let cells = shown.model.row(cx, at, &widths);
                if app.position() == Some(row) {
                    select(t, buf, Rect::new(area.x, y, area.width, 1));
                }
                cells_line(columns, &widths, cells)
            }
            Piece::More { below, above } => more(app, cx, below, above, &body.plan),
        };
        put(buf, area.x + INDENT, y, inner, line);
    }
}

/// The mark and the background of the selected row.
pub(super) fn select(t: &Theme, buf: &mut Buffer, row: Rect) {
    buf.set_style(row, t.selected());
    buf.set_span(row.x + 1, row.y, &t.span(Role::Accent, "▌"), 1);
}

fn cells_line(columns: &[Column], widths: &[u16], cells: Vec<Line<'static>>) -> Line<'static> {
    let mut line = Line::default();
    for ((column, width), cell) in columns.iter().zip(widths).zip(cells) {
        if !line.spans.is_empty() {
            line.push_span(Span::raw("  "));
        }
        let style = cell.style;
        for mut span in filled(cell, *width, column.side).spans {
            span.style = style.patch(span.style);
            line.push_span(span);
        }
    }
    line
}

/// The heads, with `▾` or `▴` at the one the rows are sorted by.
fn head(t: &Theme, columns: &[Column], inner: u16, sorted: Option<(&str, bool)>) -> Line<'static> {
    let widths = widths(columns, inner);
    let cells = columns.iter().zip(&widths).map(|(column, width)| {
        let mark = match sorted {
            Some((head, true)) if head == column.name => "▾",
            Some((head, false)) if head == column.name => "▴",
            _ => "",
        };
        let room = usize::from(*width).saturating_sub(fmt::cells(mark));
        let name = t.span(Role::Dim, fmt::fit(&column.head, room));
        Line::from(vec![name, Span::styled(mark, t.bold())])
    });
    let cells = cells.collect();
    cells_line(columns, &widths, cells)
}

/// What stands in place of the table when it has no row.
pub(super) fn without_rows(app: &App, cx: &Cx<'_>, shown: &Shown) -> Vec<Line<'static>> {
    let find = app.state().find.trim();
    if app.state().find.is_empty() {
        return shown.model.empty(cx);
    }
    let text = format!("Nothing here matches \"{find}\". Esc clears it.");
    vec![Line::from(cx.theme.span(Role::Text, text))]
}

/// `… 322 more, 22 above`, with what the page says of them.
fn more(app: &App, cx: &Cx<'_>, below: usize, above: usize, plan: &Plan) -> Line<'static> {
    let Some(shown) = &app.shown else {
        return Line::default();
    };
    let hidden: Vec<usize> = (0..shown.rows.len())
        .filter(|row| !plan.lines.contains(&Piece::Row(*row)))
        .map(|row| shown.rows[row])
        .collect();
    let number = |n: usize| fmt::number(n as u64);
    let mut text = match (below, above) {
        (0, above) => format!("… {} above", number(above)),
        (below, 0) => format!("… {} more", number(below)),
        (below, above) => format!("… {} more, {} above", number(below), number(above)),
    };
    text.push_str(&shown.model.more(cx, &hidden));
    Line::from(cx.theme.span(Role::Dim, text))
}

#[cfg(test)]
mod tests;
