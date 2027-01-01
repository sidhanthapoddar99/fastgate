//! The list: each section of the page in a box of its own, its column heads and its rows. Only
//! the rows in view are built.

use crate::app::mode::Mode;
use crate::app::{App, Shown};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Column, Drawn, Section};
use crate::shell::layout::{Body, Boxed, Piece, gap, groups, widths};
use crate::theme::{Role, Theme};
use crate::widgets::details::{self, Button};
use crate::widgets::highlight::{self, Why};
use crate::widgets::panel::{self, EDGES, Head, count};
use crate::widgets::{filled, legend};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use std::ops::Range;

pub(super) fn draw(app: &App, cx: &Cx<'_>, body: &Body, buf: &mut Buffer) {
    let Some(shown) = &app.shown else {
        return;
    };
    let t = cx.theme;
    if shown.rows.is_empty() {
        let head = Head::new(
            shown
                .sections
                .last()
                .and_then(|s| s.title.clone())
                .unwrap_or_default(),
        );
        let inner = panel::draw(t, buf, body.empty, &head);
        panel::fill(buf, inner, without_rows(app, cx, shown));
        return;
    }
    // While the menu has the keys, the page shows no selection.
    let at = app.position().filter(|_| !matches!(app.mode, Mode::Menu));
    let under = app.row_under();
    for boxed in body.boxes.iter().filter(|b| body.in_view(b.area)) {
        one(app, cx, (shown, body), boxed, (at, under), buf);
    }
    let listed = body.boxes.iter().any(|b| b.area.intersects(body.empty));
    if let Some(instead) = shown
        .model
        .instead(cx)
        .filter(|_| !listed && body.empty.height > EDGES)
    {
        super::boxed(t, buf, body.empty, instead);
    }
}

fn one(
    app: &App,
    cx: &Cx<'_>,
    (shown, body): (&Shown, &Body),
    boxed: &Boxed,
    (at, under): (Option<usize>, Option<usize>),
    buf: &mut Buffer,
) {
    let t = cx.theme;
    let section = &shown.sections[boxed.group];
    let holds = at.is_some_and(|at| boxed.rows.contains(&at));
    let head = Head {
        title: Line::raw(section.title.clone().unwrap_or_default()),
        note: note(app, cx, (shown, body), boxed),
        focused: holds,
    };
    let inner = panel::draw(t, buf, boxed.area, &head);
    let columns = &section.columns;
    let widths = widths(columns, inner.width);
    let gap = gap(inner.width);
    let lines = (inner.y..inner.bottom()).zip(&boxed.lines);
    for (y, piece) in lines.filter(|(y, _)| body.in_view(Rect::new(inner.x, *y, inner.width, 1))) {
        let line = match *piece {
            Piece::Head => heads(t, columns, (&widths, gap), app.sorted()),
            Piece::Gap => continue,
            Piece::Heading(row) => {
                let words = shown.heading(row).unwrap_or_default();
                Line::from(super::menu::heading(t, words))
            }
            Piece::Row(row) => {
                if let Some(why) = Why::of(row, at, under) {
                    // From the space before the text to the edge.
                    let whole = Rect::new(inner.x - 1, y, inner.width + 1, 1);
                    highlight::row(t, buf, whole, why);
                }
                let cells = shown.model.row(
                    cx,
                    shown.rows[row],
                    Drawn {
                        columns,
                        widths: &widths,
                    },
                );
                cells_line(columns, (&widths, gap), cells)
            }
        };
        buf.set_line(
            inner.x,
            y,
            &crate::widgets::cut(line, inner.width),
            inner.width,
        );
    }
}

/// The listed row drawn at this place of the page, up to the edges of its box.
pub(crate) fn row_at(body: &Body, at: Position) -> Option<usize> {
    let boxed = body.boxes.iter().find(|b| b.area.contains(at))?;
    let inner = panel::inner(boxed.area);
    let line = at.y.checked_sub(inner.y).filter(|l| *l < inner.height)?;
    match boxed.lines.get(usize::from(line))? {
        Piece::Row(row) => Some(*row),
        Piece::Head | Piece::Gap | Piece::Heading(_) => None,
    }
}

/// The row at a place, and where on its line each column of its section is drawn.
struct Cells<'a> {
    row: usize,
    columns: &'a [Column],
    drawn: Vec<Range<u16>>,
    /// The column under the place, unless it lies between two.
    on: Option<usize>,
}

fn cells_at<'a>(shown: &'a Shown, body: &Body, at: Position) -> Option<Cells<'a>> {
    let boxed = body.boxes.iter().find(|b| b.area.contains(at))?;
    let inner = panel::inner(boxed.area);
    let row = row_at(body, at).filter(|_| inner.contains(at))?;
    let columns = &shown.sections.get(boxed.group)?.columns;
    let (mut x, gap) = (inner.x, gap(inner.width));
    let drawn = widths(columns, inner.width).into_iter().map(|width| {
        let from = x;
        x += width + gap;
        from..from + width
    });
    let drawn: Vec<Range<u16>> = drawn.collect();
    Some(Cells {
        row,
        columns,
        on: drawn.iter().position(|cells| cells.contains(&at.x)),
        drawn,
    })
}

/// The same with the name of the column the place lies in.
pub(crate) fn cell_at(shown: &Shown, body: &Body, at: Position) -> Option<(usize, &'static str)> {
    let cells = cells_at(shown, body, at)?;
    Some((cells.row, cells.columns[cells.on?].name))
}

/// The row whose own `which` button is drawn at a place.
pub(crate) fn button_at(
    (shown, cx): (&Shown, &Cx<'_>),
    body: &Body,
    at: Position,
    which: Button,
) -> Option<usize> {
    let cells = cells_at(shown, body, at)?;
    let on = cells.on?;
    let widths = cells.drawn.iter().map(|cells| cells.end - cells.start);
    let widths: Vec<u16> = widths.collect();
    let drawn = Drawn {
        columns: cells.columns,
        widths: &widths,
    };
    let texts = shown.model.row(cx, shown.rows[cells.row], drawn);
    let button = details::button(texts.get(on)?, which)?;
    let from = cells.drawn[on].start;
    button.contains(&(at.x - from)).then_some(cells.row)
}

/// The page's own note, or how many rows are in view when not all of them are, and what the list
/// leaves out.
fn note(app: &App, cx: &Cx<'_>, (shown, body): (&Shown, &Body), boxed: &Boxed) -> Line<'static> {
    let section = &shown.sections[boxed.group];
    let count = counted(app, cx, section, boxed);
    let (more, hidden_left) = without_room(shown, body, boxed);
    let said: Vec<String> = more
        .into_iter()
        .chain(section.left_out.clone())
        .chain(hidden_left)
        .collect();
    if said.is_empty() {
        return count;
    }
    let said = Line::from(cx.theme.span(Role::Dim, said.join(" · ")));
    let mut whole = count;
    if whole.width() > 0 {
        whole.push_span(cx.theme.span(Role::Dim, " · "));
    }
    whole.extend(said.spans.clone());
    // The count gives way first: a person sees the rows, and not what is left out.
    let head = |note: &Line<'static>| Head {
        title: Line::raw(section.title.clone().unwrap_or_default()),
        note: note.clone(),
        focused: false,
    };
    match panel::on_edge(&head(&whole), boxed.area.width) {
        (_, true) => whole,
        _ => said,
    }
}

/// The boxes that have no room in a small window, on the edge of the last one that has: the way
/// to them and their rows, as `↓ Not running 2`, and anything those hidden boxes left out.
fn without_room(shown: &Shown, body: &Body, boxed: &Boxed) -> (Vec<String>, Vec<String>) {
    if body.sheet.is_some()
        || body
            .boxes
            .last()
            .is_none_or(|last| last.group != boxed.group)
    {
        return (Vec::new(), Vec::new());
    }
    let drawn = |group: usize| body.boxes.iter().any(|b| b.group == group);
    let mut more = Vec::new();
    let mut left_out = Vec::new();
    for (group, rows) in groups(shown)
        .into_iter()
        .filter(|(group, _)| !drawn(*group))
    {
        let Some(section) = shown.sections.get(group) else {
            continue;
        };
        if let Some(title) = section.title.as_deref() {
            let way = if group < boxed.group { "↑" } else { "↓" };
            more.push(format!("{way} {title} {}", in_all(shown, &rows)));
        }
        left_out.extend(section.left_out.clone());
    }
    (more, left_out)
}

/// How many rows the box with these has in all. A list read in windows counts every row of the
/// list, read or not, and the box of what stands before it counts its own.
fn in_all(shown: &Shown, rows: &[usize]) -> usize {
    let before = shown.before_window();
    let windowed = rows.first().is_some_and(|row| *row >= before);
    let paged = shown.paged().filter(|_| windowed);
    paged.map_or(rows.len(), |p| p.total)
}

fn counted(app: &App, cx: &Cx<'_>, section: &Section, boxed: &Boxed) -> Line<'static> {
    let t = cx.theme;
    let sum = usize::from(boxed.sum);
    let shown = boxed.shown() - sum;
    let rows = &boxed.rows;
    let all = app.shown.as_ref().map_or(rows.len(), |s| in_all(s, rows)) - sum;
    if shown < all {
        let hidden: Vec<usize> = boxed
            .rows
            .iter()
            .enumerate()
            .filter(|(n, _)| *n < boxed.top || *n >= boxed.top + shown)
            .filter_map(|(_, row)| app.shown.as_ref()?.rows.get(*row).copied())
            .collect();
        let more = app
            .shown
            .as_ref()
            .map(|s| s.model.more(cx, &hidden))
            .unwrap_or_default();
        let text = format!("{}{more}", count(shown, all));
        return Line::from(t.span(Role::Dim, text));
    }
    section.note.clone().unwrap_or_default()
}

fn cells_line(
    columns: &[Column],
    (widths, gap): (&[u16], u16),
    cells: Vec<Line<'static>>,
) -> Line<'static> {
    let between = " ".repeat(usize::from(gap));
    let mut line = Line::default();
    for ((column, width), cell) in columns.iter().zip(widths).zip(cells) {
        if !line.spans.is_empty() {
            line.push_span(Span::raw(between.clone()));
        }
        let style = cell.style;
        for mut span in filled(cell, *width, column.side).spans {
            span.style = style.patch(span.style);
            line.push_span(span);
        }
    }
    line
}

/// The heads in capitals, with `▾` or `▴` at the one the rows are sorted by.
fn heads(
    t: &Theme,
    columns: &[Column],
    (widths, gap): (&[u16], u16),
    sorted: Option<(&str, bool)>,
) -> Line<'static> {
    let style = t.style(Role::Dim).add_modifier(Modifier::BOLD);
    let cells = columns.iter().zip(widths).map(|(column, width)| {
        if let Some(legend) = legend::line(t, *width).filter(|_| column.bars) {
            return legend;
        }
        let mark = match sorted {
            Some((head, true)) if head == column.name => "▾",
            Some((head, false)) if head == column.name => "▴",
            _ => "",
        };
        let room = usize::from(*width).saturating_sub(fmt::cells(mark));
        let name = Span::styled(fmt::fit(&column.head.to_uppercase(), room), style);
        Line::from(vec![name, Span::styled(mark, t.bold())])
    });
    cells_line(columns, (widths, gap), cells.collect())
}

/// What stands in place of the list when it has no row.
pub(super) fn without_rows(app: &App, cx: &Cx<'_>, shown: &Shown) -> Vec<Line<'static>> {
    let find = app.state().find.trim();
    if app.state().find.is_empty() {
        return shown.model.empty(cx);
    }
    let text = format!("Nothing here matches \"{find}\". Esc clears it.");
    vec![Line::from(cx.theme.span(Role::Text, text))]
}
