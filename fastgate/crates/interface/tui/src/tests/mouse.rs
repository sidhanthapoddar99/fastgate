//! The mouse: a click on a menu entry opens its page, a click on a row selects it and a second
//! click opens it, and the wheel scrolls what is under it.

use crate::app::mode::Mode;
use crate::pages::Page;
use crate::shell::layout::{Body, Frame, Piece};
use crate::testing::{Stage, story};
use crate::widgets::panel;
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

const CLICK: MouseEventKind = MouseEventKind::Down(MouseButton::Left);

/// The cell of the menu entry whose line holds `name`.
fn entry(s: &mut Stage, name: &str) -> (u16, u16) {
    let screen = s.screen(120, 40);
    let menu = Frame::of((120, 40)).menu;
    let y = screen
        .lines()
        .enumerate()
        .skip(usize::from(menu.y))
        .find(|(_, line)| {
            line.chars()
                .take(usize::from(menu.right()))
                .collect::<String>()
                .contains(name)
        })
        .map(|(y, _)| y)
        .expect("the entry is drawn");
    (menu.x + 3, u16::try_from(y).expect("on the screen"))
}

/// The cell of the `n`th listed row in view, and its place among the listed rows.
fn row(s: &mut Stage, n: usize) -> ((u16, u16), usize) {
    s.screen(120, 40);
    let body = Body::of(s.app()).expect("a page with rows");
    let boxed = body.boxes.first().expect("a box of rows");
    let inner = panel::inner(boxed.area);
    let (line, at) = boxed
        .lines
        .iter()
        .enumerate()
        .filter_map(|(line, piece)| match piece {
            Piece::Row(at) => Some((line, *at)),
            Piece::Head => None,
        })
        .nth(n)
        .expect("enough rows");
    let y = inner.y + u16::try_from(line).expect("a short box");
    ((inner.x + 2, y), at)
}

#[test]
fn a_click_on_a_menu_entry_opens_its_page_with_the_menu_holding_the_keys() {
    let mut s = Stage::new(story());
    let errors = entry(&mut s, "Errors");
    s.mouse(CLICK, errors);
    assert_eq!(s.app().page, Page::Errors);
    assert!(matches!(s.app().mode, Mode::Menu));
    let help = entry(&mut s, "Help");
    s.mouse(CLICK, help);
    assert!(matches!(s.app().mode, Mode::Explaining { menu: true, .. }));
    let runs = entry(&mut s, "Runs");
    s.mouse(CLICK, runs);
    assert_eq!(s.app().page, Page::Runs);
    assert!(matches!(s.app().mode, Mode::Menu), "out of the help");
}

#[test]
fn a_click_on_a_row_selects_it_and_a_second_click_opens_it() {
    let mut s = Stage::new(story());
    s.press("2 esc");
    let (cell, at) = row(&mut s, 2);
    s.mouse(CLICK, cell);
    assert!(matches!(s.app().mode, Mode::Page), "into the page");
    assert_eq!(s.app().position(), Some(at));
    s.mouse(CLICK, cell);
    assert!(matches!(s.app().mode, Mode::Opened(_)), "the run opens");
}

#[test]
fn the_wheel_turns_pages_over_the_menu_and_moves_rows_over_the_page() {
    let mut s = Stage::new(story());
    s.press("2 esc");
    let menu = entry(&mut s, "Runs");
    s.mouse(MouseEventKind::ScrollDown, menu);
    assert_eq!(s.app().page, Page::Errors, "over the menu, the next page");
    s.press("2 esc");
    let (cell, _) = row(&mut s, 0);
    let before = s.app().position();
    s.mouse(MouseEventKind::ScrollDown, cell);
    assert!(matches!(s.app().mode, Mode::Page), "into the page");
    assert_eq!(s.app().page, Page::Runs);
    assert_ne!(s.app().position(), before, "the row moved");
}

#[test]
fn a_field_that_takes_text_keeps_the_mouse_out() {
    let mut s = Stage::new(story());
    s.press("2 /");
    let errors = entry(&mut s, "Errors");
    s.mouse(CLICK, errors);
    assert_eq!(s.app().page, Page::Runs);
    assert!(matches!(s.app().mode, Mode::Finding));
}

#[test]
fn the_switch_under_the_machine_shows_only_this_project_and_all_again() {
    let mut s = Stage::new(story());
    let switch = entry(&mut s, "this project");
    let here = s.app().cx().and_then(|cx| cx.facts.here.clone());
    assert!(here.is_some(), "the story is opened in a project");
    s.mouse(CLICK, switch);
    assert_eq!(s.app().scope.project, here);
    assert!(s.screen(120, 40).contains("● this project"));
    s.mouse(CLICK, switch);
    assert_eq!(s.app().scope.project, None);
}

#[test]
fn outside_a_project_the_switch_only_says_why() {
    let mut doc = story();
    doc.folder = "/tmp/no-project-here".into();
    doc.config = fastgate_status::Part::Unknown {
        why: "no fastgate.toml".into(),
    };
    let mut s = Stage::new(doc);
    let switch = entry(&mut s, "this project");
    s.mouse(CLICK, switch);
    assert_eq!(s.app().scope.project, None);
    let said = format!("{:?}", s.app().notice);
    assert!(said.contains("Open fastgate tui in a project"), "{said}");
}
