//! A big box over the page, in the middle of the page as a whole: its edge in the accent colour,
//! its title on the edge, its lines, and its keys on the last line inside. Everything around it
//! stays drawn but nearly dark, so the box is what the eye finds. Drawing, the mouse and scrolling all
//! ask [`area`], so a click lands on what is drawn.

use super::details::{Button, highlight};
use super::panel::{self, EDGES, Head, SIDES};
use crate::theme::{Role, Theme};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

/// How one side of the box follows the page's: a share of it in percent, between a least and a
/// most number of cells, and never more than the page has.
struct Side {
    share: u16,
    least: u16,
    most: u16,
}

impl Side {
    fn of(&self, page: u16) -> u16 {
        let share = u32::from(page) * u32::from(self.share) / 100;
        let share = u16::try_from(share).unwrap_or(u16::MAX);
        share.clamp(self.least, self.most).min(page)
    }
}

/// At most so wide that a line stays easy to read.
const WIDTH: Side = Side {
    share: 92,
    least: 72,
    most: 170,
};
const HEIGHT: Side = Side {
    share: 58,
    least: 20,
    most: 54,
};
/// What a box with more lines than [`HEIGHT`] gives it may grow to.
const GROWN: Side = Side {
    share: 94,
    ..HEIGHT
};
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
    WIDTH.of(over.width)
}

/// The cells inside a box over `over`, for its lines.
pub(crate) fn width(over: Rect) -> u16 {
    outer(over).saturating_sub(SIDES)
}

/// The most rows of lines a box over `over` holds.
pub(crate) fn room(over: Rect) -> u16 {
    GROWN.of(over.height).saturating_sub(EDGES + FOOT)
}

/// Where the box of `lines` rows stands over `over`: scaled with it, taller where its lines need
/// that, and in the middle both ways.
pub(crate) fn area(over: Rect, lines: usize) -> Rect {
    let width = outer(over);
    let lines = u16::try_from(lines).unwrap_or(u16::MAX).min(room(over));
    let height = HEIGHT.of(over.height).max(lines + EDGES + FOOT);
    let height = height.min(over.height);
    Rect::new(
        over.x + over.width.saturating_sub(width) / 2,
        over.y + over.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

/// Every cell of `buf` outside `keep` goes into the dark, and its symbol stays.
pub(crate) fn dim(t: &Theme, buf: &mut Buffer, keep: Rect) {
    for at in buf.area.positions() {
        if !keep.contains(at) {
            let style = t.behind(buf[at].style());
            buf[at].set_style(style);
        }
    }
}

/// `hovered`: the button under the mouse, whose whole text shows that a click takes it.
pub(crate) fn draw(
    t: &Theme,
    buf: &mut Buffer,
    over: Rect,
    popup: &Popup,
    hovered: Option<Button>,
) {
    let area = area(over, popup.lines.len());
    dim(t, buf, area);
    // A cell of the page keeps its bold under a text that sets no weight of its own.
    ratatui::widgets::Widget::render(ratatui::widgets::Clear, area, buf);
    let head = Head::new(popup.title.clone()).focused(true);
    let inner = panel::draw(t, buf, area, &head);
    let lines = Rect {
        height: inner.height.saturating_sub(FOOT),
        ..inner
    };
    panel::fill(buf, lines, popup.lines.clone());
    highlight(t, buf, lines, (&popup.lines, 0), hovered);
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

    #[test]
    fn nothing_of_the_page_under_the_box_shines_through() {
        let t = Theme::exact(Scheme::Violet);
        let over = Rect::new(0, 0, 60, 20);
        let mut buf = Buffer::empty(over);
        buf.set_style(over, t.bold().add_modifier(Modifier::UNDERLINED));
        let popup = Popup {
            title: Line::raw("Title"),
            lines: vec![Line::raw("plain words")],
            tags: vec![None],
            keys: Line::default(),
        };
        draw(&t, &mut buf, over, &popup, None);
        let inner = panel::inner(area(over, 1));
        let heavy = (inner.x..inner.x + 11).filter(|x| !buf[(*x, inner.y)].modifier.is_empty());
        assert_eq!(heavy.count(), 0);
    }

    use crate::shell::layout::Frame;
    use crate::theme::Scheme;
    use ratatui::style::{Color, Modifier, Style};

    /// The box of `lines` rows over the page of a `size` window, checked to stand in the middle.
    fn centred(size: (u16, u16), lines: usize) -> (Rect, Rect) {
        let over = Frame::of(size).unfiltered();
        let area = area(over, lines);
        let (left, right) = (area.x - over.x, over.right() - area.right());
        let (top, bottom) = (area.y - over.y, over.bottom() - area.bottom());
        assert!(left.abs_diff(right) <= 1, "{size:?}: {left} | {right}");
        assert!(top.abs_diff(bottom) <= 1, "{size:?}: {top} over {bottom}");
        (over, area)
    }

    #[test]
    fn the_box_scales_with_the_page_between_its_least_and_its_most_in_the_middle_of_it() {
        for size in [(80, 24), (120, 40), (135, 65), (200, 60)] {
            let (_, long) = centred(size, 500);
            let (over, short) = centred(size, 3);
            assert_eq!(short.width, long.width, "{size:?}: one width for every box");
            assert!(long.height >= short.height, "{size:?}: a long one grows");
            for area in [short, long] {
                assert_eq!(area, area.intersection(over), "{size:?}: on the page");
                assert!((WIDTH.least.min(over.width)..=WIDTH.most).contains(&area.width));
                assert!((HEIGHT.least.min(over.height)..=HEIGHT.most).contains(&area.height));
            }
        }
        // Between the two it is the page's share, so a larger window has a larger box.
        let sides = |size| (centred(size, 3).1.width, centred(size, 3).1.height);
        let (small, large) = (sides((120, 40)), sides((180, 60)));
        assert!(
            small.0 < large.0 && small.1 < large.1,
            "{small:?} {large:?}"
        );
        assert_eq!(sides((400, 200)), (WIDTH.most, HEIGHT.most));
    }

    #[test]
    fn cells_outside_the_box_go_dark_and_the_box_stays_as_drawn() {
        let keep = Rect::new(10, 5, 20, 8);
        let red = Style::new().fg(Color::Rgb(255, 0, 0));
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
                    assert_eq!(Some(cell.fg), red.fg, "{at:?} inside");
                    continue;
                }
                match t.is_plain() {
                    true => assert!(cell.modifier.contains(Modifier::DIM), "{at:?}"),
                    // Under a third of its own colour is left.
                    false => assert_eq!(cell.fg, Color::Rgb(76, 0, 0), "{at:?}"),
                }
            }
        }
    }
}
