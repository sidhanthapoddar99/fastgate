//! The box of the selected row is the same on every page: titled `Details`, and its command
//! block's copy button copies what `c` copies.

use crate::app::Effect;
use crate::model::look::Tab;
use crate::pages::{Copied, Page};
use crate::shell::layout::Body;
use crate::testing::{Stage, story};
use crate::widgets::details::{Button, TITLE, button, copied};
use crate::widgets::panel;
use crate::widgets::plain;
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

/// Every page with a list beside or under its detail, and each tab of Analytics, as the keys that
/// open it.
fn every_page() -> Vec<String> {
    let mut keys = Vec::new();
    for page in Page::ALL.into_iter().filter(|p| !p.is_setup()) {
        let Some(digit) = page.key() else { continue };
        if page == Page::Analytics {
            for n in 0..Tab::ALL.len() {
                keys.push(format!("{digit}{}", " tab".repeat(n)));
            }
        } else {
            keys.push(digit.to_string());
        }
    }
    keys
}

#[test]
fn every_row_of_every_page_is_told_under_the_title_details() {
    for keys in every_page() {
        let mut s = Stage::new(story());
        s.press(&keys);
        let app = s.app();
        let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
        let shown = shown.expect("a page");
        for at in 0..shown.fixed.items.len() {
            for room in [(40, 8), (60, 20), (100, crate::pages::Room::ALL)] {
                let room = crate::pages::Room {
                    width: room.0,
                    rows: room.1,
                };
                let detail = shown.model.detail(&cx, at, room);
                let title = plain(&detail.title.spans);
                assert!(
                    title == TITLE || detail.lines.is_empty() && title.is_empty(),
                    "{keys}: row {at} is titled {title:?}"
                );
            }
        }
    }
}

/// The setup pages, whose rows open a pop-up with the row's own title, as the keys that open them.
const SHEETS: [&str; 6] = [
    "8",
    "9",
    "9 esc down enter",
    "9 esc down down enter",
    "9 esc down down down enter",
    "9 esc down down down down enter",
];

#[test]
fn every_row_of_a_setup_page_names_itself_in_its_pop_up() {
    for keys in SHEETS {
        let mut s = Stage::new(story());
        s.press(keys);
        let app = s.app();
        assert!(app.page.is_setup(), "{keys}: {:?}", app.page);
        let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
        let shown = shown.expect("a page");
        for at in 0..shown.fixed.items.len() {
            let room = crate::pages::Room {
                width: 60,
                rows: crate::pages::Room::ALL,
            };
            let detail = shown.model.detail(&cx, at, room);
            let title = plain(&detail.title.spans);
            assert!(
                detail.lines.is_empty() || !title.is_empty() && title != TITLE,
                "{keys}: row {at} is titled {title:?}"
            );
        }
    }
}

#[test]
fn a_command_under_its_button_is_what_c_copies() {
    for keys in every_page() {
        let mut s = Stage::new(story());
        s.press(&keys);
        let app = s.app();
        let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
        let shown = shown.expect("a page");
        for at in 0..shown.fixed.items.len() {
            let room = crate::pages::Room {
                width: 100,
                rows: crate::pages::Room::ALL,
            };
            let lines = shown.model.detail(&cx, at, room).lines;
            let Some(head) = lines.iter().position(|l| button(l, Button::Copy).is_some()) else {
                continue;
            };
            let Copied::Text { text, .. } = shown.model.copy(&cx, at) else {
                panic!("{keys}: row {at} has a copy button and nothing to copy");
            };
            let block: Vec<String> = lines[head + 1..]
                .iter()
                .take_while(|l| copied(l, Button::Copy).is_some())
                .map(|l| plain(&l.spans))
                .collect();
            assert_eq!(block.join(" "), text, "{keys}: row {at}");
        }
    }
}

#[test]
fn a_click_on_the_copy_button_copies_as_c_does() {
    let mut s = Stage::new(story());
    s.press("2 down");
    let (width, height) = (160, 48);
    let screen = s.screen(width, height);
    let body = Body::of(s.app()).expect("a body");
    let inner = panel::inner(body.detail);
    let (x, y) = screen
        .lines()
        .enumerate()
        .skip(usize::from(inner.y))
        .find_map(|(y, line)| {
            let inside: String = line.chars().skip(usize::from(inner.x)).collect();
            let x = inside.find("⧉ c")?;
            let x = inside[..x].chars().count();
            Some((inner.x + u16::try_from(x).ok()?, u16::try_from(y).ok()?))
        })
        .unwrap_or_else(|| panic!("the detail has a copy button\n{screen}"));
    s.mouse(MouseEventKind::Down(MouseButton::Left), (x, y));
    let clicked: Vec<Effect> = std::mem::take(&mut s.did);
    s.press("c");
    let keyed: Vec<Effect> = std::mem::take(&mut s.did);
    let copies = |effects: &[Effect]| -> Vec<String> {
        let copies = effects.iter().filter_map(|e| match e {
            Effect::Copy(text) => Some(text.clone()),
            _ => None,
        });
        copies.collect()
    };
    assert_eq!(copies(&clicked).len(), 1, "{screen}");
    assert_eq!(copies(&clicked), copies(&keyed));
}

/// The run's ID, from its line in a detail: the text between the name and the button. A finding
/// names the run that saw it last.
fn id_of(line: &str) -> Option<&str> {
    let named = line.strip_prefix("Run ID");
    named
        .or_else(|| line.strip_prefix("Last run"))?
        .trim()
        .split("  ")
        .next()
}

#[test]
fn the_detail_of_every_run_that_ended_shows_the_id_that_i_copies() {
    let mut pages = Vec::new();
    for keys in every_page() {
        let mut s = Stage::new(story());
        s.press(&keys);
        let app = s.app();
        let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
        let shown = shown.expect("a page");
        for at in 0..shown.fixed.items.len() {
            let room = crate::pages::Room {
                width: 60,
                rows: crate::pages::Room::ALL,
            };
            let lines = shown.model.detail(&cx, at, room).lines;
            let told = lines.iter().find(|l| button(l, Button::CopyId).is_some());
            let told = told.map(|line| plain(&line.spans));
            let id = shown.model.run_id(&cx, at);
            assert_eq!(
                told.as_deref().and_then(id_of),
                id.as_deref(),
                "{keys}: row {at}: {told:?}"
            );
            if id.is_some() && !pages.contains(&app.page) {
                pages.push(app.page);
            }
        }
    }
    let all = [Page::Now, Page::Runs, Page::Errors, Page::Improve];
    assert_eq!(pages, all);
}

#[test]
fn a_click_on_the_button_of_the_id_copies_it_as_i_does() {
    for keys in ["2 down", "2 down enter", "2 down down down enter"] {
        let mut s = Stage::new(story());
        s.press(keys);
        let screen = s.screen(120, 40);
        let app = s.app();
        let all = (0..40).flat_map(|y| (0..120).map(move |x| (x, y)));
        let place = all
            .into_iter()
            .find(|at| app.button_at((*at).into()) == Some(Button::CopyId))
            .unwrap_or_else(|| panic!("{keys}: no button\n{screen}"));
        s.did.clear();
        s.mouse(MouseEventKind::Down(MouseButton::Left), place);
        let clicked = std::mem::take(&mut s.did);
        s.press("i");
        let keyed = std::mem::take(&mut s.did);
        let [Effect::Copy(id)] = clicked.as_slice() else {
            panic!("{keys}: {clicked:?}");
        };
        assert_eq!(id.len(), 12, "{id}");
        assert!(screen.contains(id), "{keys}: {id}\n{screen}");
        assert_eq!(clicked, keyed, "{keys}");
    }
}
