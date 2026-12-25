//! The mouse: a click on a menu entry opens its page, a click on a row selects it and a second
//! click opens it, and the wheel scrolls what is under it.

use crate::app::mode::{Mode, Over};
use crate::pages::Page;
use crate::shell::layout::{Body, Frame, Piece};
use crate::testing::{Stage, story};
use crate::widgets::panel;
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

mod commands;
mod highlight;
mod picker;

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
            Piece::Head | Piece::Gap | Piece::Heading(_) => None,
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
    // The entry, with its key, not the heading of the same name.
    let help = entry(&mut s, "Help             ?");
    s.mouse(CLICK, help);
    assert!(matches!(
        s.app().mode,
        Mode::Explaining {
            over: Over::Menu,
            ..
        }
    ));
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
        why: "no .fastgate/fastgate.yaml".into(),
    };
    let mut s = Stage::new(doc);
    let switch = entry(&mut s, "this project");
    s.mouse(CLICK, switch);
    assert_eq!(s.app().scope.project, None);
    let said = format!("{:?}", s.app().notice);
    assert!(said.contains("Open fastgate tui in a project"), "{said}");
}

/// The cell of the chip on the line `row` of the screen whose words are `text`.
fn chip(s: &mut Stage, row: u16, text: &str) -> (u16, u16) {
    let screen = s.screen(120, 40);
    let line = screen.lines().nth(usize::from(row)).expect("the line");
    let byte = line.find(text).expect("the chip is drawn");
    let x = line[..byte].chars().count();
    (u16::try_from(x).expect("on screen"), row)
}

#[test]
fn a_click_on_a_days_chip_sets_the_days_on_every_page() {
    use crate::model::look::Days;
    use crate::model::totals::Range;
    let mut s = Stage::new(story());
    s.press("4");
    let filter = Frame::of((120, 40)).filter.y;
    let month = chip(&mut s, filter, "30 days");
    s.mouse(CLICK, month);
    assert_eq!(s.app().scope.range, Range::Month);
    s.press("6");
    assert_eq!(
        s.app().scope.look.days,
        Days::Month,
        "Activity shows the same days"
    );
    let kept = chip(&mut s, filter, "All days");
    s.mouse(CLICK, kept);
    assert_eq!(s.app().scope.look.days, Days::Kept);
    assert_eq!(
        s.app().scope.range,
        Range::Month,
        "the other pages keep what they can show"
    );
}

#[test]
fn activity_tabs_turn_by_click_and_by_tab() {
    use crate::model::look::Tab;
    let mut s = Stage::new(story());
    s.press("6");
    let title = Frame::of((120, 40)).title.y;
    let machine = chip(&mut s, title, "Machine");
    s.mouse(CLICK, machine);
    assert_eq!(s.app().scope.look.tab, Tab::Machine);
    s.press("tab");
    assert_eq!(s.app().scope.look.tab, Tab::Agents);
    s.press("backtab backtab");
    assert_eq!(s.app().scope.look.tab, Tab::Runs);
}

#[test]
fn a_click_on_the_project_chip_opens_the_list_of_projects() {
    let mut s = Stage::new(story());
    s.press("2");
    let filter = Frame::of((120, 40)).filter.y;
    let project = chip(&mut s, filter, "all projects");
    s.mouse(CLICK, project);
    assert!(matches!(s.app().mode, Mode::Picking(_)));
}

#[test]
fn a_click_on_the_project_chip_opens_the_list_after_the_menu_opened_the_page() {
    for page in ["Runs", "Errors"] {
        let mut s = Stage::new(story());
        let entry = entry(&mut s, page);
        s.mouse(CLICK, entry);
        assert!(
            matches!(s.app().mode, Mode::Menu),
            "the menu holds the keys"
        );
        let filter = Frame::of((120, 40)).filter.y;
        let projects = chip(&mut s, filter, "all projects");
        s.mouse(CLICK, projects);
        assert!(
            matches!(s.app().mode, Mode::Picking(_)),
            "{page}: the list of projects opens"
        );
    }
}

/// The pages with the filter line, by the words of their menu entry.
const FILTERED: [(&str, Page); 8] = [
    ("Now", Page::Now),
    ("Runs", Page::Runs),
    ("Errors", Page::Errors),
    ("Speed", Page::Speed),
    ("Disk", Page::Disk),
    ("Activity", Page::Activity),
    ("Improve", Page::Improve),
    ("Vulnerable", Page::Vulnerabilities),
];

/// A new view on `page`, with the menu holding the keys: reached by a click on its entry, after
/// a click on another one, because a click on the open page's entry gives the page the keys; or
/// by the menu's arrow keys from Runs, after Esc gives the menu the keys.
fn in_menu(page: (&str, Page), click: bool) -> Stage {
    let mut s = Stage::new(story());
    if click {
        let other = if page.1 == Page::Runs {
            "Errors"
        } else {
            "Runs"
        };
        for name in [other, page.0] {
            let at = entry(&mut s, name);
            s.mouse(CLICK, at);
        }
    } else {
        s.press("2 esc");
        assert!(
            matches!(s.app().mode, Mode::Menu),
            "Esc gives the menu the keys"
        );
        let (from, to) = (Page::Runs.place(), page.1.place());
        let key = if to < from { "up" } else { "down" };
        for _ in 0..from.abs_diff(to) {
            s.press(key);
        }
    }
    assert_eq!(s.app().page, page.1, "{}: reached", page.0);
    assert!(
        matches!(s.app().mode, Mode::Menu),
        "{}: the menu holds the keys",
        page.0
    );
    s
}

#[test]
fn the_first_click_on_a_chip_works_on_every_page_whatever_opened_it() {
    use crate::model::look::Days;
    use crate::model::totals::Range;
    let filter = Frame::of((120, 40)).filter.y;
    for page in FILTERED {
        for click in [true, false] {
            let how = if click { "a click" } else { "the arrows" };
            let mut s = in_menu(page, click);
            let projects = chip(&mut s, filter, "all projects");
            s.mouse(CLICK, projects);
            assert!(
                matches!(s.app().mode, Mode::Picking(_)),
                "{} by {how}: the list of projects opens",
                page.0
            );
            if !page.1.has_range() {
                continue;
            }
            let mut s = in_menu(page, click);
            let month = chip(&mut s, filter, "30 days");
            s.mouse(CLICK, month);
            let set = s.app().scope.range == Range::Month || s.app().scope.look.days == Days::Month;
            assert!(set, "{} by {how}: the days are set", page.0);
        }
    }
}

#[test]
fn the_switch_under_the_machine_takes_the_first_click_on_every_page() {
    for page in FILTERED {
        for click in [true, false] {
            let mut s = in_menu(page, click);
            let here = s.app().cx().and_then(|cx| cx.facts.here.clone());
            let switch = entry(&mut s, "this project");
            s.mouse(CLICK, switch);
            assert_eq!(s.app().scope.project, here, "{}, click {click}", page.0);
        }
    }
}
