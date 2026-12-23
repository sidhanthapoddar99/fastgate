//! The list of projects takes the mouse as its keys: a click on a row picks it, a click outside
//! its box closes it, and the wheel moves the mark.

use super::{CLICK, chip, entry};
use crate::app::mode::Mode;
use crate::app::trail::Pick;
use crate::shell::layout::Frame;
use crate::testing::{Stage, story};
use ratatui::crossterm::event::MouseEventKind;

/// A view with the list of projects open, on Runs.
fn picking() -> Stage {
    let mut s = Stage::new(story());
    s.press("2 p");
    assert!(matches!(s.app().mode, Mode::Picking(_)), "the list is open");
    s
}

/// The cell of the list's row whose line holds `name`, and that row's project.
fn row(s: &mut Stage, name: &str) -> ((u16, u16), Option<String>) {
    let screen = s.screen(120, 40);
    let page = Frame::of((120, 40)).page;
    let y = screen
        .lines()
        .enumerate()
        .skip(usize::from(page.y) + 3)
        .find(|(_, line)| {
            let inside: String = line.chars().skip(usize::from(page.x)).collect();
            inside.trim_start_matches(['│', ' ', '▌']).starts_with(name)
        })
        .map(|(y, _)| u16::try_from(y).expect("on screen"))
        .expect("the row is drawn");
    let Mode::Picking(picker) = &s.app().mode else {
        panic!("the list is open");
    };
    let project = picker.shown().into_iter().find(|r| r.name == name);
    let project = project.expect("a listed project").pick.clone();
    let project = match project {
        Pick::One(id) => Some(id),
        _ => None,
    };
    ((page.x + 6, y), project)
}

#[test]
fn a_click_on_a_row_picks_its_project_and_closes_the_list() {
    let mut s = picking();
    let (at, project) = row(&mut s, "harbor");
    assert!(project.is_some(), "harbor is a project");
    s.mouse(CLICK, at);
    assert!(matches!(s.app().mode, Mode::Page), "the list closed");
    assert_eq!(s.app().scope.project, project);
    // All projects again, by a click.
    s.press("p");
    let (at, all) = row(&mut s, "all projects");
    s.mouse(CLICK, at);
    assert_eq!(s.app().scope.project, all);
    assert_eq!(all, None);
}

#[test]
fn a_click_outside_the_list_or_on_its_chip_closes_it_and_keeps_the_project() {
    let mut s = picking();
    let before = s.app().scope.project.clone();
    let menu = entry(&mut s, "Errors");
    s.mouse(CLICK, menu);
    assert!(matches!(s.app().mode, Mode::Page), "outside: closed");
    assert_eq!(s.app().scope.project, before);
    assert_eq!(
        s.app().page,
        crate::pages::Page::Runs,
        "the click only closed it"
    );
    s.press("p");
    let filter = Frame::of((120, 40)).filter.y;
    let projects = chip(&mut s, filter, "all projects");
    s.mouse(CLICK, projects);
    assert!(matches!(s.app().mode, Mode::Page), "the chip: closed");
    assert_eq!(s.app().scope.project, before);
}

#[test]
fn a_click_inside_the_box_but_on_no_row_leaves_it_open() {
    let mut s = picking();
    let page = Frame::of((120, 40)).page;
    s.mouse(CLICK, (page.x + 6, page.y + 1));
    assert!(matches!(s.app().mode, Mode::Picking(_)), "the title line");
    s.mouse(CLICK, (page.x + 6, page.bottom() - 2));
    assert!(matches!(s.app().mode, Mode::Picking(_)), "under the rows");
}

#[test]
fn the_wheel_over_the_list_moves_the_mark_and_keys_still_work() {
    let mut s = picking();
    let marked = |s: &mut Stage| match &s.app().mode {
        Mode::Picking(picker) => picker.at,
        _ => panic!("the list is open"),
    };
    let page = Frame::of((120, 40)).page;
    let over = (page.x + 6, page.y + 4);
    s.mouse(MouseEventKind::ScrollDown, over);
    s.mouse(MouseEventKind::ScrollDown, over);
    assert_eq!(marked(&mut s), 2);
    s.mouse(MouseEventKind::ScrollUp, over);
    assert_eq!(marked(&mut s), 1);
    // Typing still narrows, and Esc still closes.
    s.press("h a r");
    assert_eq!(marked(&mut s), 0);
    assert!(s.screen(120, 40).contains("Which project?   har"));
    s.press("esc");
    assert!(matches!(s.app().mode, Mode::Page));
}

#[test]
fn the_foot_names_the_way_out() {
    let s = picking();
    let screen = s.screen(120, 40);
    let foot = screen.lines().last().expect("a foot line");
    assert!(
        foot.contains("Enter pick") && foot.contains("Esc close"),
        "{foot}"
    );
}
