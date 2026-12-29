//! A settings page scrolls as a whole: every box at full height, the key numbers with them.

use super::{GLOBAL, LOCAL, PROJECT, rows_of, stage, to};
use crate::shell::layout::{Body, Frame};
use crate::testing::{Stage, story};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};
use ratatui::layout::Position;

const SIZE: (u16, u16) = (120, 40);

fn top(stage: &mut Stage) -> usize {
    Body::of(stage.app()).expect("a page is shown").top()
}

/// A cell in the middle of the page.
fn middle() -> (u16, u16) {
    let page = Frame::of(SIZE).page_of(crate::pages::Page::Global, false);
    (page.x + page.width / 2, page.y + page.height / 2)
}

/// Whether the selected row is drawn.
fn marked(screen: &str) -> bool {
    let page = usize::from(Frame::of(SIZE).page_of(crate::pages::Page::Global, false).x);
    screen
        .lines()
        .any(|l| l.chars().skip(page).any(|c| c == '▌'))
}

#[test]
fn no_box_but_the_projects_cuts_its_rows_and_the_key_numbers_scroll_away() {
    for page in [GLOBAL, PROJECT, LOCAL] {
        let mut stage = super::on(story(), page, "", SIZE);
        let body = Body::of(stage.app()).expect("a page is shown");
        let whole = |b: &crate::shell::layout::Boxed| b.limited || b.shown() == b.rows.len();
        assert!(body.boxes.iter().all(whole));
        let first = stage.screen(SIZE.0, SIZE.1);
        assert!(first.contains("╭ Settings"), "{first}");
        assert!(first.contains('▐'), "a bar says there is more\n{first}");
        stage.press("end");
        let last = stage.screen(SIZE.0, SIZE.1);
        assert!(!last.contains("╭ Settings"), "{last}");
        assert!(marked(&last), "{last}");
        stage.press("home");
        assert_eq!(stage.screen(SIZE.0, SIZE.1), first);
    }
}

#[test]
fn a_page_that_fits_has_no_bar_and_does_not_move() {
    let mut stage = stage(story(), "end", 200, 200);
    assert_eq!(top(&mut stage), 0);
    assert!(!stage.screen(200, 200).contains('▐'));
}

#[test]
fn the_arrows_keep_the_row_and_its_box_s_title_in_view_both_ways() {
    let mut stage = stage(story(), "", SIZE.0, SIZE.1);
    let rows = stage.app().shown.as_ref().expect("shown").rows.len();
    for key in ["down", "up"] {
        for _ in 1..rows {
            stage.press(key);
            let at = stage.app().position().expect("a row");
            let body = Body::of(stage.app()).expect("shown");
            let held = body.boxes.iter().find(|b| b.rows.contains(&at));
            let held = held.expect("its box").clone();
            let edge = |y: u16| ratatui::layout::Rect {
                y,
                height: 1,
                ..held.area
            };
            if held.rows.first() == Some(&at) {
                assert!(body.in_view(edge(held.area.y)), "{key} to {at}");
            }
            if held.rows.last() == Some(&at) {
                assert!(body.in_view(edge(held.area.bottom() - 1)), "{key} to {at}");
            }
            assert!(marked(&stage.screen(SIZE.0, SIZE.1)), "{key} to {at}");
        }
    }
    assert_eq!(top(&mut stage), 0, "the key numbers are back");
}

#[test]
fn the_wheel_turns_the_page_and_the_selection_stays_on_the_screen() {
    let mut stage = stage(story(), "", SIZE.0, SIZE.1);
    stage.mouse(MouseEventKind::ScrollDown, middle());
    assert_eq!(top(&mut stage), 3);
    assert_eq!(stage.app().position(), Some(0), "its row is still in view");
    for _ in 0..60 {
        stage.mouse(MouseEventKind::ScrollDown, middle());
        assert!(marked(&stage.screen(SIZE.0, SIZE.1)));
    }
    let end = top(&mut stage);
    assert!(end > 3);
    // Reading the settings again moves nothing.
    stage.send(crate::app::Msg::Catalogue(Ok(super::settings_story())));
    assert_eq!(top(&mut stage), end);
    for _ in 0..60 {
        stage.mouse(MouseEventKind::ScrollUp, middle());
    }
    assert_eq!(top(&mut stage), 0);
}

#[test]
fn a_click_on_a_scrolled_page_meets_the_row_that_is_drawn_there() {
    let mut stage = stage(story(), "end", SIZE.0, SIZE.1);
    let screen = stage.screen(SIZE.0, SIZE.1);
    let y = u16::try_from(rows_of(&screen, &["target-dir"])[0]).expect("fits");
    let before = top(&mut stage);
    assert!(before > 0);
    let x = middle().0;
    stage.mouse(MouseEventKind::Down(MouseButton::Left), (x, y));
    let selected = stage.app().position().expect("a row");
    let key = stage.app().shown.as_ref().and_then(|s| s.item(selected));
    assert!(key.is_some_and(|i| i.key.0.ends_with("target-dir")));
    // The page stays where it is, so a second click meets the same row.
    assert_eq!(top(&mut stage), before);
    // The line over the page is no part of it.
    let above = Position::new(
        x,
        Frame::of(SIZE).page_of(crate::pages::Page::Global, false).y - 1,
    );
    assert!(Body::of(stage.app()).expect("shown").under(above).is_none());
    let down = to(&mut stage, "fact:");
    stage.press(&format!("home {down}"));
    assert!(stage.screen(SIZE.0, SIZE.1).contains("Build folders"));
}
