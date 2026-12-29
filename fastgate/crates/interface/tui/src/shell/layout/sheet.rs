//! A page that scrolls as a whole: its key numbers and every box at full height stand on one
//! sheet, taller than the window when it must be, and the window shows a part of it. The sheet's
//! places start where the window does, so a sheet that fits is drawn as it is laid out.

use super::boxes::window;
use super::{Body, Boxed, EDGES, Piece, TILE, groups, thumb};
use crate::app::{App, Shown};
use crate::pages::RowKey;
use ratatui::layout::{Position, Rect};

/// Which part of the sheet is in view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sheet {
    /// Where the part in view stands on the screen.
    pub(crate) window: Rect,
    /// The sheet's lines above it.
    pub(crate) top: u16,
    /// All of the sheet's lines.
    whole: u16,
    /// The rows of the list above and below the ones read, which the scroll bar counts as lines.
    unread: (usize, usize),
}

impl Sheet {
    /// The part in view, in the sheet's own places.
    pub(crate) fn view(&self) -> Rect {
        Rect {
            y: self.window.y + self.top,
            ..self.window
        }
    }

    /// The last line the window can start at.
    fn most(&self) -> u16 {
        self.whole.saturating_sub(self.window.height)
    }

    /// The marked part of the scroll bar beside the window: how much of the sheet is in view, and
    /// where. `None` when all of it is.
    pub(crate) fn thumb(&self) -> Option<Rect> {
        let (height, most) = (self.window.height, self.most());
        if (most == 0 && self.unread == (0, 0)) || height == 0 {
            return None;
        }
        let (before, after) = self.unread;
        let at = (
            before + usize::from(self.top),
            before + usize::from(most) + after,
        );
        let (long, above) = thumb(usize::from(self.whole) + before + after, at, height);
        Some(Rect::new(
            self.window.right(),
            self.window.y + above,
            1,
            long,
        ))
    }
}

/// The parts of a page that has rows, one under the other at full height.
pub(super) fn body(app: &App, shown: &Shown, tiles: bool, page: Rect) -> Body {
    let tiles = Rect {
        height: if tiles { TILE } else { 0 },
        ..page
    };
    let mut y = tiles.bottom();
    let mut boxes = Vec::new();
    for (group, rows) in groups(shown) {
        let limit = shown.sections.get(group).and_then(|s| s.limit);
        let sum = ends_in_sum(shown, &rows);
        let (view, top) = in_view(app, limit, &rows, sum);
        let lines = lines(shown, group, &view);
        let height = EDGES.saturating_add(u16::try_from(lines.len()).unwrap_or(u16::MAX));
        boxes.push(Boxed {
            group,
            area: Rect { y, height, ..page },
            lines,
            limited: view.len() < rows.len(),
            sum,
            rows,
            top,
        });
        y = y.saturating_add(height);
    }
    let whole = y - page.y;
    let line = app.position().and_then(|at| line_of(&boxes, at));
    let line = line.map(|(_, y)| usize::from(y - page.y));
    let (count, room) = (usize::from(whole), usize::from(page.height));
    let top = window(count, room, app.state().top, line);
    Body {
        tiles,
        boxes,
        sheet: Some(Sheet {
            window: page,
            top: u16::try_from(top).unwrap_or(0),
            whole,
            unread: shown.paged().map_or((0, 0), |p| {
                let read = shown.rows.len();
                (p.offset, p.total.saturating_sub(p.offset + read))
            }),
        }),
        ..Body::default()
    }
}

/// The rows of a box that are in view, and the first of them: all, or in a box that shows only so
/// many the ones about the selected row, with their sum under them.
fn in_view(app: &App, limit: Option<usize>, rows: &[usize], sum: bool) -> (Vec<usize>, usize) {
    let Some(limit) = limit else {
        return (rows.to_vec(), 0);
    };
    let (list, sum) = rows.split_at(rows.len() - usize::from(sum));
    let at = app.position();
    let at = at.and_then(|at| list.iter().position(|row| *row == at));
    let top = window(list.len(), limit, app.state().rows, at);
    let view = list.iter().skip(top).take(limit).chain(sum);
    (view.copied().collect(), top)
}

/// Whether the last of these rows is the sum of the others.
fn ends_in_sum(shown: &Shown, rows: &[usize]) -> bool {
    let last = rows.last().and_then(|row| shown.item(*row));
    last.is_some_and(|item| item.key == RowKey::projects_sum())
}

/// A box's lines: its column heads, then its rows, each heading over the first row it holds and
/// apart from what stands above it.
fn lines(shown: &Shown, group: usize, rows: &[usize]) -> Vec<Piece> {
    let head = shown.sections.get(group).is_some_and(|s| s.head);
    let mut lines: Vec<Piece> = head.then_some(Piece::Head).into_iter().collect();
    let mut under = None;
    for row in rows {
        let heading = shown.heading(*row);
        if heading != under && heading.is_some() {
            lines.extend((!lines.is_empty()).then_some(Piece::Gap));
            lines.push(Piece::Heading(*row));
        }
        under = heading;
        lines.push(Piece::Row(*row));
    }
    lines
}

/// The box of a listed row, and the sheet's line the row stands on.
fn line_of(boxes: &[Boxed], at: usize) -> Option<(&Boxed, u16)> {
    let boxed = boxes.iter().find(|b| b.rows.contains(&at))?;
    let line = boxed.lines.iter().position(|p| *p == Piece::Row(at))?;
    let line = u16::try_from(line).ok()?;
    Some((boxed, boxed.area.y + EDGES / 2 + line))
}

impl Body {
    /// Whether any of this area is in view.
    pub(crate) fn in_view(&self, area: Rect) -> bool {
        self.sheet.is_none_or(|s| s.view().intersects(area))
    }

    /// The place on the page under a cell of the screen.
    pub(crate) fn under(&self, at: Position) -> Option<Position> {
        match &self.sheet {
            None => Some(at),
            Some(sheet) if sheet.window.contains(at) => Some(Position {
                y: at.y + sheet.top,
                ..at
            }),
            Some(_) => None,
        }
    }

    /// The smallest area that holds every part in view whole.
    pub(crate) fn drawn(&self) -> Rect {
        let parts = self.boxes.iter().map(|b| b.area).chain([self.tiles]);
        let parts = parts.filter(|area| self.in_view(*area));
        parts.reduce(Rect::union).unwrap_or_default()
    }

    /// Where a sheet starts once a move landed on this row: as little moved as shows the row with
    /// what belongs to it, which is the title over a box's first row, the heading right over a
    /// row, the edge under a box's last, and the key numbers over the page's first. `None` on a
    /// page that is no sheet.
    pub(crate) fn landed(&self, at: usize) -> Option<usize> {
        let sheet = self.sheet?;
        let (boxed, line) = line_of(&self.boxes, at)?;
        let from = match boxed.rows.first() == Some(&at) {
            true if at == 0 => sheet.window.y,
            true => boxed.area.y,
            false => line - u16::from(boxed.lines.contains(&Piece::Heading(at))),
        };
        let to = match boxed.rows.last() == Some(&at) {
            true => boxed.area.bottom(),
            false => line + 1,
        };
        let least = (to - sheet.window.y).saturating_sub(sheet.window.height);
        Some(usize::from(sheet.top.max(least).min(from - sheet.window.y)))
    }

    /// Where a sheet starts after the wheel turned it by so many lines, and the row in view
    /// nearest to the selected one, so the selection never leaves the screen.
    pub(crate) fn wheeled(&self, by: i8, at: usize) -> Option<(usize, usize)> {
        let sheet = self.sheet?;
        let top = sheet
            .top
            .saturating_add_signed(i16::from(by))
            .min(sheet.most());
        let view = Sheet { top, ..sheet }.view();
        let near = self.rows_in(view).min_by_key(|row| row.abs_diff(at));
        Some((usize::from(top), near.unwrap_or(at)))
    }

    /// The rows whose line is in this part of the sheet.
    pub(super) fn rows_in(&self, view: Rect) -> impl Iterator<Item = usize> {
        let boxes = self.boxes.iter().filter(move |b| b.area.intersects(view));
        boxes.flat_map(move |b| {
            let lines = (b.area.y + EDGES / 2..).zip(&b.lines);
            lines.filter_map(move |(y, piece)| match piece {
                Piece::Row(row) if (view.y..view.bottom()).contains(&y) => Some(*row),
                _ => None,
            })
        })
    }
}
