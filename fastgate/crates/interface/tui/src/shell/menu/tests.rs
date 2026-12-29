//! The menu's lines: its groups with their headings, and what a short terminal gives up first.

use super::room::{Foot, room};
use super::{Entry, GROUPS, Spot, entry_at, here, machine, places, spots};
use crate::pages::Page;
use crate::shell::layout::{Frame, LEAST};
use crate::testing::{Stage, blank, fresh, story};
use crate::widgets::panel;
use ratatui::layout::Rect;

/// The menu's inside at this size.
fn inner(width: u16, height: u16) -> Rect {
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

/// Every entry of the groups, top to bottom.
fn entries() -> Vec<Entry> {
    let groups = GROUPS.iter().flat_map(|(_, group)| group.iter());
    groups.copied().collect()
}

#[test]
fn each_heading_stands_right_over_its_pages_and_a_gap_ends_the_last_group() {
    let lines = spots(inner(120, 40));
    let at = |spot: Spot| lines.iter().find(|(s, _)| *s == spot).map(|(_, y)| *y);
    for (head, first) in [
        ("Resources", Page::Speed),
        ("Analytics", Page::Analytics),
        ("Settings", Page::InForce),
    ] {
        let head = at(Spot::Heading(head)).expect("the heading");
        assert_eq!(at(Spot::Entry(Entry::Page(first))), Some(head + 1));
    }
    let help = at(Spot::Entry(Entry::Help)).expect("the help");
    // Only a gap stands between the last of the settings and the help.
    let last = at(Spot::Entry(Entry::Page(Page::Export))).expect("export");
    assert_eq!(help, last + 2);
    let screen = Stage::new(story()).screen(120, 40);
    let menu = screen.lines().filter_map(|line| line.split('│').nth(1));
    let lines: Vec<String> = menu
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    for said in [
        "Resources",
        "Activity 7",
        "Remote CI ·",
        "Analytics",
        "Analytics ·",
        "Improve 8",
        "AI slop guard ·",
        "Code quality ·",
        "Settings",
        "Machine",
    ] {
        assert!(lines.iter().any(|line| line == said), "{said}\n{screen}");
    }
}

#[test]
fn a_heading_is_no_entry_and_a_click_on_it_opens_nothing() {
    let area = Frame::of((120, 40)).menu;
    assert_eq!(heads(120, 40).len(), 3);
    for (_, y) in heads(120, 40) {
        assert_eq!(entry_at(area, y), None);
    }
}

#[test]
fn a_shorter_menu_gives_up_the_bars_then_the_gaps_then_the_foot_and_the_headings_last() {
    let all = entries().len();
    let heads = GROUPS.iter().filter(|(head, _)| head.is_some()).count();
    for height in (LEAST.1..=60).rev() {
        let inside = inner(120, height);
        let has = room(inside);
        let gaps = has.gaps.iter().filter(|gap| **gap).count();
        let free = usize::from(inside.height).checked_sub(all);
        assert_eq!(has.headed, free >= Some(heads), "{height} rows: headings");
        if has.foot == Foot::Tall {
            assert_eq!(gaps, GROUPS.len() - 1, "{height} rows: bars without a gap");
        }
        if has.foot != Foot::Nothing {
            assert!(has.headed, "{height} rows: a foot in place of the headings");
        }
        if free.is_some() {
            assert_eq!(places(inside).len(), all, "{height} rows: every entry");
            let last = spots(inside).last().map_or(0, |(_, y)| *y);
            let under = usize::from(inside.bottom() - 1 - last);
            assert!(under >= usize::from(has.foot.rows()), "{height} rows: foot");
        }
    }
    // The sizes most terminals have.
    let tall = room(inner(120, 50));
    assert!(tall.headed && tall.foot == Foot::Tall);
    let usual = room(inner(120, 40));
    assert!(usual.headed && usual.foot == Foot::Short);
    assert!(usual.gaps[1..].iter().all(|gap| *gap));
    let short = room(inner(120, 30));
    assert!(short.headed && short.foot == Foot::Here);
    let plans = |e: &Entry| matches!(e, Entry::Page(page) if page.is_soon());
    let plans = entries().iter().filter(|e| plans(e)).count();
    let small = places(inner(80, 24)).len();
    assert_eq!(small, all - plans, "all but the plans at 80 by 24");
}

#[test]
fn the_machine_takes_no_more_rows_than_the_menu_keeps_for_it() {
    for doc in [story(), blank(), fresh()] {
        let mut stage = Stage::new(doc);
        let app = stage.app();
        let cx = app.cx().expect("a document");
        for (tall, rows) in [(true, machine::TALL), (false, machine::SHORT)] {
            let lines = machine::lines(&cx, inner(120, 40).width, tall);
            assert!(lines.len() <= usize::from(rows), "{}", lines.len());
        }
        let here = here::lines(&cx, inner(120, 40).width);
        assert_eq!(here.len(), usize::from(here::ROWS));
    }
}

#[test]
fn the_arrows_and_tab_follow_the_menu_from_the_first_page_to_the_last_and_round() {
    let page = |entry| match entry {
        Entry::Page(page) => Some(page),
        Entry::Help => None,
    };
    let pages: Vec<Page> = entries().into_iter().filter_map(page).collect();
    assert_eq!(pages, Page::ALL, "the arrows' order is the menu's");
    for (key, back) in [("down", "up"), ("tab", "backtab")] {
        let mut stage = Stage::new(story());
        stage.press("1 esc");
        for page in pages.iter().skip(1).chain([&Page::Now]) {
            stage.press(key);
            assert_eq!(stage.app().page, *page, "{key}");
        }
        stage.press(back);
        assert_eq!(stage.app().page, Page::Integrations, "{back}");
    }
}

#[test]
fn a_click_opens_the_page_that_stands_there() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    for size in [(120, 40), (120, 30), (80, 24)] {
        let mut stage = Stage::new(story());
        stage.screen(size.0, size.1);
        for (entry, y) in places(inner(size.0, size.1)) {
            let Entry::Page(page) = entry else { continue };
            let x = inner(size.0, size.1).x;
            stage.mouse(MouseEventKind::Down(MouseButton::Left), (x, y));
            assert_eq!(stage.app().page, page, "{size:?}");
        }
    }
}
