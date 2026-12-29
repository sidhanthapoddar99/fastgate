//! The menu and the page take turns with the keys: the menu's arrows go through the pages, Enter
//! goes into the page, whose arrows move its rows, and Esc comes back out.

use crate::app::mode::{Mode, Over};
use crate::pages::Page;
use crate::testing::{Stage, story};

#[test]
fn the_menu_arrows_turn_pages_and_the_page_arrows_move_rows() {
    let mut s = Stage::new(story());
    s.press("esc");
    assert!(matches!(s.app().mode, Mode::Menu), "out of the page");
    let screen = s.screen(120, 40);
    let footer = screen.lines().last().expect("a footer");
    assert!(footer.contains("Enter go in"), "{footer}");
    s.press("down down down");
    assert_eq!(s.app().page, Page::Errors, "down goes through the pages");
    s.press("up");
    assert_eq!(s.app().page, Page::Runs);
    let before = s.app().position();
    s.press("enter");
    assert!(matches!(s.app().mode, Mode::Page), "into the page");
    s.press("down");
    assert_eq!(
        s.app().page,
        Page::Runs,
        "the page's arrows leave the menu alone"
    );
    assert_ne!(s.app().position(), before, "and move the row");
    s.press("right left tab");
    assert_eq!(
        s.app().page,
        Page::Runs,
        "no arrow or Tab in the page turns it"
    );
    s.press("esc");
    assert!(matches!(s.app().mode, Mode::Menu));
    s.press("right");
    assert!(matches!(s.app().mode, Mode::Page), "→ also goes in");
}

#[test]
fn the_page_shows_no_selection_while_the_menu_has_the_keys() {
    let mut s = Stage::new(story());
    s.press("3");
    let inside = s.screen(120, 40);
    s.press("esc");
    let outside = s.screen(120, 40);
    let marks = |screen: &str| screen.lines().filter(|l| l.contains("│▌")).count();
    assert_eq!(marks(&inside), 2, "the menu's mark and the row's: {inside}");
    assert_eq!(marks(&outside), 1, "the menu's mark alone: {outside}");
}

#[test]
fn help_from_the_menu_goes_back_to_the_menu() {
    let mut s = Stage::new(story());
    s.press("esc ?");
    assert!(matches!(
        s.app().mode,
        Mode::Explaining {
            over: Over::Menu,
            ..
        }
    ));
    s.press("esc");
    assert!(matches!(s.app().mode, Mode::Menu));
}

#[test]
fn the_view_starts_in_the_menu() {
    let app = crate::app::App::new(crate::app::Start {
        theme: crate::theme::Theme::plain(crate::Scheme::Violet),
        takes: crate::copy::Takes::Maybe,
        home: None,
        size: (120, 40),
        note: None,
    });
    assert!(matches!(app.mode, Mode::Menu));
}
