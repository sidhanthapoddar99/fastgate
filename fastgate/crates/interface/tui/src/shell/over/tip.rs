//! What the place under the mouse says, in a small box beside it. It is worked out from the same
//! layout that the screen is drawn from, so it always speaks of what stands there now.

use crate::app::App;
use crate::app::mode::Mode;
use crate::fmt;
use crate::pages::said::Tip;
use crate::shell::detail::{Laid, tip_in};
use crate::shell::layout::{self, Body, inner_room};
use crate::theme::Theme;
use crate::widgets::details::Button;
use crate::widgets::panel::{self, EDGES, Head, SIDES};
use crate::widgets::told;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

/// The widest box, so a tip never hides most of what it speaks of.
const MOST: u16 = 58;
/// Between the longest name of a fact and what it says.
const APART: usize = 2;

/// What a command and its button say.
const COPIES: &str = "Click to copy";

/// The tip of the place `at`: of a command, on an opened run, or on a page that shows its rows.
pub(crate) fn at(app: &App, at: Position) -> Option<Tip> {
    if !layout::fits(app.size) {
        return None;
    }
    if matches!(app.button_at(at), Some(Button::Copy | Button::CopyId)) {
        return Some(Tip::new(COPIES));
    }
    if let Some((picture, (line, cell))) = app.picture_at(at) {
        return picture.tip(&app.cx()?, line, cell);
    }
    if !matches!(app.mode, Mode::Menu | Mode::Page) {
        return None;
    }
    let body = Body::of(app).filter(|body| body.sheet.is_none())?;
    if body.detail.contains(at) {
        return Laid::under(app, at)?.tip(at).cloned();
    }
    let (cx, shown) = (app.cx()?, app.shown.as_ref()?);
    if body.below.contains(at) {
        let below = shown.model.below(&cx, inner_room(body.below))?;
        return tip_in(body.below, (&below.hints, 0), at).cloned();
    }
    let (row, column) = crate::shell::table::cell_at(shown, &body, at)?;
    shown.model.tip(&cx, *shown.rows.get(row)?, column)
}

/// Draws the tip beside the mouse: under it where it fits, else over it.
pub(crate) fn draw(t: &Theme, buf: &mut Buffer, mouse: Position, tip: &Tip) {
    let screen = buf.area;
    let names = tip.facts.iter().map(|(name, _)| fmt::cells(name)).max();
    let names = u16::try_from(names.map_or(0, |n| n + APART)).unwrap_or(0);
    let says = tip.facts.iter().map(|(_, says)| fmt::cells(says)).max();
    let says = u16::try_from(says.unwrap_or(0)).unwrap_or(MOST);
    let title = u16::try_from(tip.title.width()).unwrap_or(MOST);
    let width = (names.saturating_add(says)).max(title.saturating_add(1));
    let width = width.min(MOST).min(screen.width.saturating_sub(SIDES));
    let lines: Vec<Line<'static>> = tip
        .facts
        .iter()
        .flat_map(|(name, says)| told(t, name, says, width, names))
        .collect();
    let Some(area) = beside(screen, mouse, (width + SIDES, lines.len())) else {
        return;
    };
    let inner = panel::draw(t, buf, area, &Head::new(tip.title.clone()).focused(true));
    panel::fill(buf, inner, lines);
}

/// A place for a box of this size near the mouse that does not cover it.
fn beside(screen: Rect, mouse: Position, (width, lines): (u16, usize)) -> Option<Rect> {
    let height = u16::try_from(lines).ok()? + EDGES;
    let x = (mouse.x + 1).min(screen.right().checked_sub(width)?);
    let y = match mouse.y + 1 + height <= screen.bottom() {
        true => mouse.y + 1,
        false => mouse.y.checked_sub(height)?,
    };
    Some(Rect::new(x, y, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tip_stands_under_the_mouse_else_over_it_and_never_on_it() {
        let screen = Rect::new(0, 0, 60, 20);
        let at = |x, y| beside(screen, Position::new(x, y), (20, 3));
        assert_eq!(at(5, 2), Some(Rect::new(6, 3, 20, 5)));
        assert_eq!(
            at(55, 2),
            Some(Rect::new(40, 3, 20, 5)),
            "kept on the screen"
        );
        assert_eq!(at(5, 18), Some(Rect::new(6, 13, 20, 5)), "over the mouse");
        assert_eq!(beside(screen, Position::new(5, 2), (20, 30)), None);
        assert_eq!(beside(screen, Position::new(5, 2), (80, 3)), None);
    }
}
