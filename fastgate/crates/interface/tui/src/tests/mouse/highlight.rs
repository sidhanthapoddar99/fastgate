//! The row under the mouse stands out of every list as the selected one does, with its own sign.

use crate::shell::layout::{Body, Piece};
use crate::testing::{Stage, story};
use crate::theme::{Scheme, Theme};
use crate::widgets::panel;
use ratatui::crossterm::event::MouseEventKind;

const SIZE: (u16, u16) = (120, 40);

/// The sign before the row on this line, and whether the row stands out up to its last cell.
fn look(s: &mut Stage, theme: &Theme, at: (u16, u16)) -> (String, bool) {
    let buffer = s.styled(SIZE.0, SIZE.1);
    let body = Body::of(s.app()).expect("a page with rows");
    let boxed = body.boxes.iter().find(|b| b.area.contains(at.into()));
    let boxed = boxed.expect("a box of rows").area;
    let ground = |x: u16| buffer[(x, at.1)].style().bg == theme.selected().bg;
    let whole = (boxed.x + 1..boxed.right() - 2).all(ground);
    (buffer[(boxed.x + 1, at.1)].symbol().to_owned(), whole)
}

/// The place of the selected row of a page and of another row in view, each with its place among
/// the listed rows.
type Placed = ((u16, u16), usize);
fn two(s: &mut Stage) -> [Placed; 2] {
    s.styled(SIZE.0, SIZE.1);
    let selected = s.app().position().expect("a selected row");
    let body = Body::of(s.app()).expect("a page with rows");
    let mut rows = Vec::new();
    for boxed in body.boxes.iter().filter(|b| body.in_view(b.area)) {
        let inner = panel::inner(boxed.area);
        for (y, piece) in (inner.y..inner.bottom()).zip(&boxed.lines) {
            if let Piece::Row(at) = piece {
                rows.push(((inner.x + 2, y), *at));
            }
        }
    }
    let find = |is: bool| {
        *rows
            .iter()
            .find(|(_, at)| (*at == selected) == is)
            .expect("a row")
    };
    [find(true), find(false)]
}

/// The keys that show each list of the view with rows in the story.
const LISTS: [&str; 8] = ["1", "2", "3", "4", "5", "7", "8", "9"];

#[test]
fn the_row_under_the_mouse_stands_out_in_every_list() {
    let theme = Theme::exact(Scheme::Violet);
    for keys in LISTS {
        let mut s = Stage::new(story()).theme(theme);
        s.press(keys);
        let [(first, at), (second, other)] = two(&mut s);
        assert_eq!(look(&mut s, &theme, first), ("▌".into(), true), "{keys}");
        assert_eq!(look(&mut s, &theme, second), (" ".into(), false), "{keys}");
        s.mouse(MouseEventKind::Moved, second);
        assert_eq!(look(&mut s, &theme, second).0, "▎", "{keys}: its sign");
        assert_eq!(s.app().position(), Some(at), "{keys}: only a click selects");
        assert_eq!(look(&mut s, &theme, first), ("▌".into(), true), "{keys}");
        assert_eq!(s.app().row_under(), Some(other), "{keys}");
        // The selected one keeps its own sign under the mouse.
        s.mouse(MouseEventKind::Moved, first);
        assert_eq!(look(&mut s, &theme, first).0, "▌", "{keys}");
        assert_eq!(look(&mut s, &theme, second), (" ".into(), false), "{keys}");
    }
}

#[test]
fn the_screen_is_drawn_again_when_another_row_is_under_the_mouse() {
    let mut s = Stage::new(story());
    s.press("3");
    let [(cell, _), (next, _)] = two(&mut s);
    s.mouse(MouseEventKind::Moved, cell);
    s.app().take_dirty();
    s.mouse(MouseEventKind::Moved, next);
    assert!(s.app().take_dirty(), "another row stands out");
}

#[test]
fn without_colour_a_sign_says_which_row_it_is() {
    let theme = Theme::plain(Scheme::Violet);
    let mut s = Stage::new(story()).theme(theme);
    s.press("2");
    let [_, (cell, _)] = two(&mut s);
    s.mouse(MouseEventKind::Moved, cell);
    assert_eq!(look(&mut s, &theme, cell).0, "▎");
}

#[test]
fn the_list_of_projects_marks_the_row_under_the_mouse_too() {
    let mut s = Stage::new(story());
    s.styled(SIZE.0, SIZE.1);
    s.press("2 p");
    let screen = s.screen(SIZE.0, SIZE.1);
    let lines: Vec<&str> = screen.lines().collect();
    let chosen = lines.iter().position(|l| l.contains("│ ▌  fastgate"));
    let chosen = chosen.unwrap_or_else(|| panic!("no chosen project\n{screen}"));
    s.mouse(MouseEventKind::Moved, (40, chosen as u16 + 1));
    let over = s.screen(SIZE.0, SIZE.1);
    let marked = over.lines().position(|l| l.contains('▎'));
    assert_eq!(marked, Some(chosen + 1), "{over}");
}
