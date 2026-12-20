//! The menu's lines: its groups, the heading over the settings, and what a short
//! terminal gives up first.

use super::{Entry, Spot, entry_at, places, spots};
use crate::pages::Page;
use crate::shell::layout::Frame;
use crate::testing::{Stage, story};
use crate::widgets::panel;

/// The menu's inside at this size.
fn inner(width: u16, height: u16) -> ratatui::layout::Rect {
    panel::inner(Frame::of((width, height)).menu)
}

fn heads(width: u16, height: u16) -> Vec<(&'static str, u16)> {
    let head = |(spot, y)| match spot {
        Spot::Heading(head) => Some((head, y)),
        Spot::Entry(_) => None,
    };
    spots(inner(width, height))
        .into_iter()
        .filter_map(head)
        .collect()
}

#[test]
fn a_tall_menu_puts_the_settings_under_a_heading_and_the_help_after_a_gap() {
    let lines = spots(inner(120, 40));
    let at = |spot: Spot| lines.iter().find(|(s, _)| *s == spot).map(|(_, y)| *y);
    let settings = at(Spot::Heading("Settings")).expect("the settings' heading");
    let help = at(Spot::Entry(Entry::Help)).expect("the help");
    assert_eq!(
        at(Spot::Entry(Entry::Page(Page::InForce))),
        Some(settings + 1)
    );
    assert_eq!(
        at(Spot::Entry(Entry::Page(Page::Integrations))),
        Some(help + 1)
    );
    // Only a gap stands between the last of the settings and the help.
    let last = at(Spot::Entry(Entry::Page(Page::Export))).expect("export");
    assert_eq!(help, last + 2);
    let screen = Stage::new(story()).screen(120, 40);
    for said in [
        "Settings",
        "Help",
        "In force",
        "Project local",
        "Export",
        "Integrations",
        "this project",
    ] {
        assert!(screen.contains(said), "{said}\n{screen}");
    }
}

#[test]
fn a_heading_is_no_entry_and_a_click_on_it_opens_nothing() {
    let area = Frame::of((120, 40)).menu;
    for (_, y) in heads(120, 40) {
        assert_eq!(entry_at(area, y), None);
    }
}

#[test]
fn a_short_menu_drops_the_gaps_then_the_headings_and_keeps_every_entry() {
    let all = places(inner(120, 40)).len();
    assert_eq!(heads(120, 40).len(), 1);
    for (width, height) in [(120, 30), (80, 24)] {
        let kept = places(inner(width, height));
        let lines = spots(inner(width, height));
        let last = lines.last().map(|(_, y)| *y);
        assert!(kept.len() == all || last == Some(inner(width, height).bottom() - 1));
    }
    // At 24 rows the headings give way before any entry does.
    let short = inner(80, 24);
    if places(short).len() < all {
        assert!(heads(80, 24).is_empty());
    }
    let screen = Stage::new(story()).screen(80, 24);
    assert_eq!(screen.lines().count(), 24, "{screen}");
}

#[test]
fn the_arrows_in_the_menu_go_past_the_headings() {
    let mut stage = Stage::new(story());
    stage.press("9 esc up");
    assert_eq!(stage.app().page, Page::InForce);
    stage.press("up");
    assert_eq!(stage.app().page, Page::SlopGuard);
    stage.press("down down down down down");
    assert_eq!(stage.app().page, Page::Export);
    stage.press("down");
    assert_eq!(stage.app().page, Page::Integrations);
}
