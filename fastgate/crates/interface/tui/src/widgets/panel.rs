//! The one box that every part of every page stands in: a rounded edge, its title on the top
//! edge, a short note at the right of it, and the lines inside on the panel's shade.

use crate::fmt;
use crate::theme::{Role, Theme};
use crate::widgets::cut;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// What a box says of itself. `focused`: it has the keys, so its edge is the accent.
#[derive(Default, Clone)]
pub(crate) struct Head {
    pub(crate) title: Line<'static>,
    pub(crate) note: Line<'static>,
    pub(crate) focused: bool,
}

impl Head {
    pub(crate) fn new(title: impl Into<Line<'static>>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    pub(crate) fn focused(self, focused: bool) -> Self {
        Self { focused, ..self }
    }
}

/// The rows a box takes around its lines: its top and bottom edge.
pub(crate) const EDGES: u16 = 2;
/// The columns it takes: an edge and a space on each side.
pub(crate) const SIDES: u16 = 4;

/// Draws the box and gives back the room inside it, a space in from each side.
pub(crate) fn draw(t: &Theme, buf: &mut Buffer, area: Rect, head: &Head) -> Rect {
    if area.width < SIDES || area.height < EDGES {
        return Rect::default();
    }
    buf.set_style(area, t.panel());
    for at in area.positions() {
        buf[at].set_symbol(" ");
    }
    let edge = t.edge(head.focused);
    let (left, right, top, bottom) = (area.x, area.right() - 1, area.y, area.bottom() - 1);
    for x in left + 1..right {
        buf[(x, top)].set_symbol("─").set_style(edge);
        buf[(x, bottom)].set_symbol("─").set_style(edge);
    }
    for y in top + 1..bottom {
        buf[(left, y)].set_symbol("│").set_style(edge);
        buf[(right, y)].set_symbol("│").set_style(edge);
    }
    for (x, y, corner) in [
        (left, top, "╭"),
        (right, top, "╮"),
        (left, bottom, "╰"),
        (right, bottom, "╯"),
    ] {
        buf[(x, y)].set_symbol(corner).set_style(edge);
    }
    titles(t, buf, area, head);
    inner(area)
}

/// Where a box's lines go inside its edges.
pub(crate) fn inner(area: Rect) -> Rect {
    if area.width < SIDES || area.height < EDGES {
        return Rect::default();
    }
    Rect::new(
        area.x + 2,
        area.y + 1,
        area.width - SIDES,
        area.height - EDGES,
    )
}

/// The title from the left corner, the note up to the right one, each with a space around it.
/// The note gives way first, then the title is cut.
fn titles(t: &Theme, buf: &mut Buffer, area: Rect, head: &Head) {
    let room = usize::from(area.width.saturating_sub(4));
    let title_w = head.title.width();
    if title_w > 0 {
        let mut title = head.title.clone();
        let colour = match head.focused {
            true => t.style(Role::Accent),
            false => t.style(Role::Text),
        };
        title.style = colour.add_modifier(Modifier::BOLD).patch(title.style);
        let title = cut(title, u16::try_from(room).unwrap_or(0));
        let width = u16::try_from(title.width()).unwrap_or(0);
        buf.set_span(area.x + 1, area.y, &Span::raw(" "), 1);
        buf.set_line(area.x + 2, area.y, &title, width);
        buf.set_span(area.x + 2 + width, area.y, &Span::raw(" "), 1);
    }
    if let Some(at) = note(area, head) {
        let mut note = head.note.clone();
        note.style = t.style(Role::Dim).patch(note.style);
        buf.set_span(at.x - 1, at.y, &Span::raw(" "), 1);
        buf.set_line(at.x, at.y, &note, at.width);
        buf.set_span(at.right(), at.y, &Span::raw(" "), 1);
    }
}

/// Where the title stands on the top edge of the box.
pub(crate) fn title(area: Rect, head: &Head) -> Option<Rect> {
    let room = area
        .width
        .checked_sub(SIDES)
        .filter(|_| area.height >= EDGES)?;
    let width = u16::try_from(head.title.width()).unwrap_or(u16::MAX);
    Some(Rect::new(area.x + 2, area.y, width.min(room), 1))
}

/// Where the note stands on the top edge of the box, when it has room there.
pub(crate) fn note(area: Rect, head: &Head) -> Option<Rect> {
    let room = usize::from(area.width.saturating_sub(4));
    let (note, title) = (head.note.width(), head.title.width());
    let fits = title + 2 + note + 2 < room || title == 0;
    let width = u16::try_from(note).ok().filter(|w| *w > 0 && fits)?;
    let x = area.right().checked_sub(3 + width)?;
    Some(Rect::new(x, area.y, width, 1))
}

/// What of the head has room on the top edge of a box `width` wide: the title, and the note
/// beside it.
pub(crate) fn on_edge(head: &Head, width: u16) -> (bool, bool) {
    let room = usize::from(width.saturating_sub(4));
    let (title, note) = (head.title.width(), head.note.width());
    let title_fits = title <= room;
    let note_fits = note == 0 || title + 2 + note + 2 < room;
    (title_fits, title_fits && note_fits)
}

/// Lines into the room of a box, each cut with `…` at its width.
pub(crate) fn fill(buf: &mut Buffer, inner: Rect, lines: impl IntoIterator<Item = Line<'static>>) {
    for (y, line) in (inner.y..inner.bottom()).zip(lines) {
        buf.set_line(inner.x, y, &cut(line, inner.width), inner.width);
    }
}

/// A count for a box's note: `3`, or `3 of 41` when not all are listed.
pub(crate) fn count(shown: usize, all: usize) -> String {
    match shown == all {
        true => fmt::number(all as u64),
        false => format!(
            "{} of {}",
            fmt::number(shown as u64),
            fmt::number(all as u64)
        ),
    }
}
