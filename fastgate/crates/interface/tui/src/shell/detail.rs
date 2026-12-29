//! The detail of the selected row in its box. A page that says more than the box holds gives all
//! of it, and the box shows a window of it that scrolls. Drawing, the wheel and the mouse over a
//! line all ask this one place, so they agree on what stands where.

use super::layout::{Body, inner_room};
use crate::app::App;
use crate::cx::Cx;
use crate::pages::said::{self, Does, Hint, Tip};
use crate::pages::{PageModel, Room, RowKey};
use crate::theme::{Role, Theme};
use crate::widgets::details::{self, Button, TITLE, on_button};
use crate::widgets::highlight::{self, Why};
use crate::widgets::panel::{self, Head};
use crate::widgets::{plain, wrapped};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

/// A box of fewer rows shows the page's most important lines, not a window to scroll.
const SCROLLS: u16 = 12;

/// The detail laid out: its box, every line of it and the first one in view.
pub(crate) struct Laid {
    area: Rect,
    head: Head,
    lines: Vec<Line<'static>>,
    hints: Vec<Hint>,
    pub(crate) top: usize,
    /// The row it tells of.
    pub(crate) key: RowKey,
}

impl Laid {
    /// `None` without a selected row or without room for its detail.
    pub(crate) fn of(app: &App, cx: &Cx<'_>, area: Rect) -> Option<Self> {
        let shown = app.shown.as_ref()?;
        let at = app.selected().filter(|_| area.height > 0)?;
        let key = shown.fixed.items.get(at)?.key.clone();
        let mut room = inner_room(area);
        if shown.model.tells_all() && room.rows >= SCROLLS {
            room.rows = Room::ALL;
        }
        let made = spilled(cx.theme, &*shown.model, (cx, at), (room, area.width));
        let (head, mut lines, hints, spare) = made;
        fill(&mut lines, spare, inner_room(area).rows.into());
        details::ruled(cx.theme, &mut lines, room.width);
        let mut laid = Self {
            area,
            head,
            lines,
            hints,
            top: 0,
            key,
        };
        laid.top = match &app.state().read {
            Some((key, top)) if *key == laid.key => (*top).min(laid.last_top()),
            _ => 0,
        };
        Some(laid)
    }

    /// The same for the mouse, which is asked for before anything is drawn.
    pub(crate) fn under(app: &App, at: Position) -> Option<Self> {
        let body = Body::of(app).filter(|body| body.sheet.is_none())?;
        let cx = app.cx().filter(|_| body.detail.contains(at))?;
        Self::of(app, &cx, body.detail)
    }

    fn rows(&self) -> usize {
        usize::from(inner_room(self.area).rows)
    }

    /// The furthest it scrolls, where its last line stands at the foot of the box.
    pub(crate) fn last_top(&self) -> usize {
        self.lines.len().saturating_sub(self.rows())
    }

    /// The button of the lines in view under `at`.
    pub(crate) fn button_at(&self, at: Position) -> Option<Button> {
        on_button(panel::inner(self.area), &self.lines, self.top, at)
    }

    /// What the line under the mouse says, and the place it says it of.
    pub(crate) fn tip(&self, at: Position) -> Option<&Tip> {
        tip_in(self.area, (&self.hints, self.top), at)
    }

    /// What a click on the line under the mouse does.
    pub(crate) fn does(&self, at: Position) -> Option<&Does> {
        let hint = hint_in(self.area, (&self.hints, self.top), at)?;
        hint.does.as_ref()
    }

    /// The row under the mouse, when it is one that says something as a whole.
    fn row_at(&self, at: Position) -> Option<Rect> {
        let inner = panel::inner(self.area);
        let hint = hint_in(self.area, (&self.hints, self.top), at)?;
        let row = match hint.is_row() {
            // From the space before the text to the edge, as in a list.
            true => Rect::new(inner.x - 1, at.y, inner.width + 1, 1),
            false => {
                let cells = hint.cells.start..hint.cells.end.min(inner.width);
                Rect::new(inner.x + cells.start, at.y, cells.end - cells.start, 1)
            }
        };
        hint.stands_out.then_some(row)
    }

    /// `over`: the button under the mouse, whose whole text shows that a click takes it.
    pub(crate) fn draw(
        self,
        t: &Theme,
        buf: &mut Buffer,
        (mouse, over): (Option<Position>, Option<Button>),
    ) {
        let (area, top, last) = (self.area, self.top, self.last_top());
        let (all, rows) = (self.lines.len(), self.rows());
        let under = mouse.and_then(|at| self.row_at(at));
        let inner = panel::draw(t, buf, area, &self.head);
        panel::fill(buf, inner, self.lines.iter().skip(top).cloned());
        details::highlight(t, buf, inner, (&self.lines, top), over);
        if let (None, Some(row)) = (over, under) {
            highlight::row(t, buf, row, Why::Hovered);
        }
        if last == 0 || inner.height == 0 {
            return;
        }
        let (length, start) = super::layout::thumb(all, (top, last), inner.height);
        for y in inner.y + start..inner.y + start + length {
            buf.set_span(area.right() - 1, y, &t.span(Role::Dim, "▐"), 1);
        }
        let hidden = all - top - rows;
        let text = match hidden {
            0 => " K or the wheel goes back up ".to_owned(),
            n => format!(" ↓ {n} below, J or the wheel "),
        };
        let width = u16::try_from(crate::fmt::cells(&text)).unwrap_or(u16::MAX);
        if width + 4 <= area.width {
            let x = area.right() - 2 - width;
            buf.set_span(x, area.bottom() - 1, &t.span(Role::Dim, text), width);
        }
    }
}

/// The tip of a box's line at this place on the screen; `top` lines of the box are scrolled away.
pub(crate) fn tip_in(area: Rect, hints: (&[Hint], usize), at: Position) -> Option<&Tip> {
    hint_in(area, hints, at).map(|hint| &hint.tip)
}

fn hint_in(area: Rect, (hints, top): (&[Hint], usize), at: Position) -> Option<&Hint> {
    let inner = panel::inner(area);
    if !inner.contains(at) {
        return None;
    }
    let (line, cell) = (usize::from(at.y - inner.y) + top, at.x - inner.x);
    hints
        .iter()
        .find(|h| h.lines.contains(&line) && h.cells.contains(&cell))
}

/// The head of the box, its lines, what the mouse reads in them, and what may fill the rows left.
type Spilled = (Head, Vec<Line<'static>>, Vec<Hint>, Vec<Line<'static>>);

/// The detail under its fixed title. A note longer than the top edge has room for stands inside,
/// as the box's first lines, and the page is asked again for the rows that are left, so that no
/// word of it is cut.
fn spilled(
    t: &Theme,
    model: &dyn PageModel,
    (cx, at): (&Cx<'_>, usize),
    (room, width): (Room, u16),
) -> Spilled {
    let detail = model.detail(cx, at, room);
    // A title of its own would be lost here, under the fixed one.
    debug_assert!(
        detail.title.spans.is_empty() || detail.title == Line::raw(TITLE),
        "the Details box would drop the title {:?}",
        detail.title
    );
    let head = Head {
        title: Line::raw(TITLE),
        note: detail.right.clone(),
        focused: false,
    };
    let (_, note_fits) = panel::on_edge(&head, width);
    if note_fits {
        return (head, detail.lines, detail.hints, detail.spare);
    }
    let mut inside = noted(t, &detail.right, room.width);
    let taken = u16::try_from(inside.len()).unwrap_or(u16::MAX);
    let rows = room.rows.saturating_sub(taken);
    let detail = model.detail(cx, at, Room { rows, ..room });
    let hints = said::moved(detail.hints, inside.len()).collect();
    inside.extend(detail.lines);
    (Head::new(Line::raw(TITLE)), inside, hints, detail.spare)
}

/// Under the lines, after an empty one, as much of `spare` as the box has rows left for: its
/// heading with at least one line.
fn fill(lines: &mut Vec<Line<'static>>, spare: Vec<Line<'static>>, rows: usize) {
    let left = rows.saturating_sub(lines.len() + 1);
    if left >= 2 && spare.len() >= 2 {
        lines.push(Line::default());
        lines.extend(spare.into_iter().take(left));
    }
}

/// The note that the edge has no room for, as lines. One that fits its line keeps its own
/// colours, such as a project's dot.
fn noted(t: &Theme, note: &Line<'static>, width: u16) -> Vec<Line<'static>> {
    match note.width() {
        0 => Vec::new(),
        cells if cells <= usize::from(width) => vec![note.clone()],
        _ => wrapped(t, Role::Dim, &plain(&note.spans), width),
    }
}
