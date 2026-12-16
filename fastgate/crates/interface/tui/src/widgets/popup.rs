//! A big box over the page, in the middle of the page as a whole: its edge in the accent colour,
//! its title on the edge, its lines, and its keys on the last line inside. Everything around it
//! stays drawn but dimmed, so the box is what the eye finds. Drawing, the mouse and scrolling all
//! ask [`area`], so a click lands on what is drawn.

use super::panel::{self, EDGES, Head, SIDES};
use crate::theme::{Role, Theme};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Modifier;
use ratatui::text::Line;

/// The widest a box gets, so a line stays easy to read on a wide window.
const MOST: u16 = 110;
/// The share of the page's width the box takes, in percent.
const WIDE: u16 = 80;
/// The share of the page's height the box may take at most, in percent.
const TALL: u16 = 85;
/// The rows inside under its lines: a blank one, then the keys.
const FOOT: u16 = 2;

pub(crate) struct Popup {
    pub(crate) title: Line<'static>,
    pub(crate) lines: Vec<Line<'static>>,
    /// The option each line shows, where a click on it picks that option.
    pub(crate) tags: Vec<Option<usize>>,
    pub(crate) keys: Line<'static>,
}

/// The box's whole width over `over`, edges included.
fn outer(over: Rect) -> u16 {
    (over.width * WIDE / 100)
        .min(MOST)
        .max(SIDES.min(over.width))
}

/// The cells inside a box over `over`, for its lines.
pub(crate) fn width(over: Rect) -> u16 {
    outer(over).saturating_sub(SIDES)
}

/// The most rows of lines a box over `over` holds.
pub(crate) fn room(over: Rect) -> u16 {
    (over.height * TALL / 100).saturating_sub(EDGES + FOOT)
}

/// Where the box of `lines` rows stands over `over`: as tall as its lines need, up to its most,
/// and in the middle both ways.
pub(crate) fn area(over: Rect, lines: usize) -> Rect {
    let width = outer(over);
    let lines = u16::try_from(lines).unwrap_or(u16::MAX).min(room(over));
    let height = (lines + EDGES + FOOT).min(over.height);
    Rect::new(
        over.x + over.width.saturating_sub(width) / 2,
        over.y + over.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

/// Every cell of `buf` outside `keep` turns dim: its symbol stays, its colour turns the theme's
/// dim one, and without colour it takes the dim modifier.
pub(crate) fn dim(t: &Theme, buf: &mut Buffer, keep: Rect) {
    let style = match t.is_plain() {
        true => ratatui::style::Style::new().add_modifier(Modifier::DIM),
        false => t.style(Role::Dim).remove_modifier(Modifier::BOLD),
    };
    for at in buf.area.positions() {
        if !keep.contains(at) {
            buf[at].set_style(style);
        }
    }
}

pub(crate) fn draw(t: &Theme, buf: &mut Buffer, over: Rect, popup: &Popup) {
    let area = area(over, popup.lines.len());
    dim(t, buf, area);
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

/// A rule across the box, between its options and what explains them.
pub(crate) fn rule(t: &Theme, width: u16) -> Line<'static> {
    Line::from(t.span(Role::Dim, "─".repeat(usize::from(width))))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::layout::Frame;
    use crate::theme::Scheme;
    use ratatui::style::{Color, Style};

    /// The box of `lines` rows over the page of a `size` window, checked to stand in the middle.
    fn centred(size: (u16, u16), lines: usize) -> (Rect, Rect) {
        let over = Frame::of(size).unfiltered();
        let area = area(over, lines);
        let (left, right) = (area.x - over.x, over.right() - area.right());
        let (top, bottom) = (area.y - over.y, over.bottom() - area.bottom());
        assert!(left.abs_diff(right) <= 1, "{size:?}: {left} | {right}");
        assert!(top.abs_diff(bottom) <= 1, "{size:?}: {top} over {bottom}");
        assert_eq!(area.width, (over.width * 80 / 100).min(110), "{size:?}");
        assert!(area.height <= over.height * 85 / 100, "{size:?}: {area:?}");
        (over, area)
    }

    #[test]
    fn the_box_stands_in_the_middle_of_the_page_at_120_by_40_and_200_by_60() {
        for size in [(120, 40), (200, 60)] {
            let (_, long) = centred(size, 500);
            let (_, short) = centred(size, 3);
            assert_eq!(short.height, 3 + EDGES + FOOT, "as tall as its lines");
            assert!(long.height > short.height, "a long one grows to its most");
        }
        let (over, wide) = centred((200, 60), 10);
        assert_eq!(wide.width, MOST, "at most {MOST} cells on {over:?}");
    }

    #[test]
    fn cells_outside_the_box_turn_dim_and_the_box_stays_as_drawn() {
        let keep = Rect::new(10, 5, 20, 8);
        let red = Style::new().fg(Color::Red);
        for t in [Theme::exact(Scheme::Violet), Theme::plain(Scheme::Violet)] {
            let mut buf = Buffer::empty(Rect::new(0, 0, 60, 20));
            for at in buf.area.positions() {
                buf[at].set_symbol("x").set_style(red);
            }
            dim(&t, &mut buf, keep);
            for at in buf.area.positions() {
                let cell = &buf[at];
                assert_eq!(cell.symbol(), "x", "the cells stay");
                if keep.contains(at) {
                    assert_eq!(cell.fg, Color::Red, "{at:?} inside");
                    continue;
                }
                match t.is_plain() {
                    true => assert!(cell.modifier.contains(Modifier::DIM), "{at:?}"),
                    false => assert_eq!(Some(cell.fg), t.style(Role::Dim).fg, "{at:?}"),
                }
            }
        }
    }
}
