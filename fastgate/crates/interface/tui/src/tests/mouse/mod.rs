//! The mouse: a click on a menu entry opens its page, a click on a row selects it and a second
//! click opens it, and the wheel scrolls what is under it.

use crate::app::mode::{Mode, Over};
use crate::pages::Page;
use crate::shell::layout::{Body, Frame, Piece};
use crate::testing::{Stage, quiet, story};
use crate::widgets::panel;
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

mod commands;
mod highlight;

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
fn clear_cache_asks_once_and_only_when_the_machine_holds_builds() {
    let mut doc = story();
    assert!(
        !Stage::new(doc.clone())
            .screen(120, 40)
            .contains("Clear RAM")
    );
    let fastgate_status::Part::Read(machine) = &mut doc.machine else {
        panic!("missing machine")
    };
    let usage = machine.ram_cache.get_or_insert_default();
    usage.effective_bytes = Some(8 << 30);
    usage.total.occupied_bytes = 2 << 30;
    usage.rust.occupied_bytes = 2 << 30;
    let mut s = Stage::new(doc);
    let button = entry(&mut s, "Clear RAM");
    assert!(
        s.screen(120, 40)
            .lines()
            .any(|line| line.contains("Clear RAM") && line.contains("2.0GiB"))
    );
    s.mouse(CLICK, button);
    s.mouse(MouseEventKind::Up(MouseButton::Left), button);
    s.mouse(MouseEventKind::Moved, button);
    assert!(s.screen(120, 40).contains("Clear idle RAM cache entries?"));
    s.press("n");
    let clears = |s: &Stage| {
        s.did
            .iter()
            .filter(|effect| matches!(effect, crate::app::Effect::Work(crate::app::Work::ClearRam)))
            .count()
    };
    assert_eq!(clears(&s), 0);
    s.mouse(CLICK, button);
    s.press("y");
    assert_eq!(clears(&s), 1);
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
    let mut s = Stage::new(quiet(story()));
    s.press("3 >harbor");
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
    s.press("3 esc");
    let menu = entry(&mut s, "Runs");
    s.mouse(MouseEventKind::ScrollDown, menu);
    assert_eq!(s.app().page, Page::Errors, "over the menu, the next page");
    s.press("3 esc");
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
    s.press("3 >harbor /");
    let errors = entry(&mut s, "Errors");
    s.mouse(CLICK, errors);
    assert_eq!(s.app().page, Page::Runs);
    assert!(matches!(s.app().mode, Mode::Finding));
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
    s.press("5 >harbor");
    let filter = Frame::of((120, 40)).filter.y;
    let month = chip(&mut s, filter, "30 days");
    s.mouse(CLICK, month);
    assert_eq!(s.app().scope.range, Range::Month);
    s.press("7 >*");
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
    s.press("7 >*");
    let title = Frame::of((120, 40)).title.y;
    let machine = chip(&mut s, title, "Machine");
    s.mouse(CLICK, machine);
    assert_eq!(s.app().scope.look.tab, Tab::Machine);
    s.press("tab");
    assert_eq!(s.app().scope.look.tab, Tab::Agents);
    s.press("backtab backtab");
    assert_eq!(s.app().scope.look.tab, Tab::Runs);
}

/// The pages whose days a person chooses, by the words of their menu entry.
const FILTERED: [(&str, Page); 4] = [
    ("Errors", Page::Errors),
    ("Speed", Page::Speed),
    ("Disk", Page::Disk),
    ("Activity", Page::Activity),
];

/// A new view of the only project on `page`, so its days are there at once, with the menu holding the keys: reached by a click on its entry, after
/// a click on another one, because a click on the open page's entry gives the page the keys; or
/// by the menu's arrow keys from Runs, after Esc gives the menu the keys.
fn in_menu(page: (&str, Page), click: bool) -> Stage {
    let mut s = Stage::new(crate::tests::levels::alone());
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
        s.press("3 esc");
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
            let month = chip(&mut s, filter, "30 days");
            s.mouse(CLICK, month);
            let set = s.app().scope.range == Range::Month || s.app().scope.look.days == Days::Month;
            assert!(set, "{} by {how}: the days are set", page.0);
        }
    }
}
