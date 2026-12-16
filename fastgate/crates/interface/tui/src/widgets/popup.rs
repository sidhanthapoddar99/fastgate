//! A box over the page, in the middle of what it covers: its edge in the accent colour, its title
//! on the edge, its lines, and its keys on the last line inside. What lies under it stays drawn
//! around it.

use super::panel::{self, EDGES, Head, SIDES};
use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

/// The widest a box gets, so a line stays easy to read on a wide window.
const MOST: u16 = 104;
/// The rows inside under its lines: a blank one, then the keys.
const FOOT: u16 = 2;

pub(crate) struct Popup {
    pub(crate) title: Line<'static>,
    pub(crate) lines: Vec<Line<'static>>,
    /// The option each line shows, where a click on it picks that option.
    pub(crate) tags: Vec<Option<usize>>,
    pub(crate) keys: Line<'static>,
}

/// The cells inside a box over `over`, for its lines.
pub(crate) fn width(over: Rect) -> u16 {
    over.width.saturating_sub(4).min(MOST).saturating_sub(SIDES)
}

/// The most rows of lines a box over `over` holds.
pub(crate) fn room(over: Rect) -> u16 {
    over.height.saturating_sub(2 + EDGES + FOOT)
}

/// Where the box of `lines` rows stands over `over`.
fn area(over: Rect, lines: usize) -> Rect {
    let width = width(over) + SIDES;
    let lines = u16::try_from(lines).unwrap_or(u16::MAX).min(room(over));
    let height = lines + EDGES + FOOT;
    Rect::new(
        over.x + over.width.saturating_sub(width) / 2,
        over.y + over.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

pub(crate) fn draw(t: &Theme, buf: &mut Buffer, over: Rect, popup: &Popup) {
    let area = area(over, popup.lines.len());
    let head = Head::new(popup.title.clone()).focused(true);
    let inner = panel::draw(t, buf, area, &head);
    let lines = Rect {
        height: inner.height.saturating_sub(FOOT),
        ..inner
    };
    panel::fill(buf, lines, popup.lines.clone());
    if inner.height > 0 {
        buf.set_line(inner.x, inner.bottom() - 1, &popup.keys, inner.width);
    }
}

/// What a click at `at` meets: `None` outside the box, else the option of the line under it.
pub(crate) fn at(over: Rect, popup: &Popup, at: Position) -> Option<Option<usize>> {
    let area = area(over, popup.lines.len());
    if !area.contains(at) {
        return None;
    }
    let inner = panel::inner(area);
    let row = at.y.checked_sub(inner.y).map(usize::from);
    Some(row.and_then(|row| popup.tags.get(row).copied().flatten()))
}
