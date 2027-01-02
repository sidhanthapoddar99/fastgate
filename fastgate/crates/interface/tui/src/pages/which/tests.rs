//! Which run a detail is about, at every size: the ID with its button, and the version.

mod groups;

use crate::app::Effect;
use crate::pages::{Page, Room};
use crate::shell::layout::LEAST;
use crate::testing::{Stage, story};
use crate::theme::{Scheme, Theme};
use crate::widgets::details::{Button, button, run_id_line};
use crate::widgets::plain;
use fastgate_status::{Part, Status};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

#[test]
fn the_id_of_a_run_is_in_its_details_at_every_size_with_its_whole_button() {
    let mut seen = Vec::new();
    for keys in ["1", "3 >harbor"] {
        for theme in [
            Theme::plain(Scheme::Violet),
            Theme::plain(Scheme::Violet).on_console(),
        ] {
            let mut s = Stage::new(story()).theme(theme);
            s.press(keys);
            let app = s.app();
            let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
            let shown = shown.expect("a page");
            let runs =
                (0..shown.fixed.items.len()).filter(|at| shown.model.run_id(&cx, *at).is_some());
            for at in runs {
                let of = |width, rows| {
                    let room = Room { width, rows };
                    shown.model.detail(&cx, at, room).lines
                };
                for (width, rows) in (24..90).flat_map(|w| [1, 3, 6, 12, 40].map(|r| (w, r))) {
                    let lines = of(width, rows);
                    let mut buttons = lines.iter().filter_map(|l| button(l, Button::CopyId));
                    let button = buttons.next();
                    let end = button
                        .unwrap_or_else(|| panic!("{keys} {at} at {width} x {rows}: {lines:?}"))
                        .end;
                    assert!(end <= width, "{keys} {at} at {width}: {lines:?}");
                }
                seen.push(app.page);
            }
        }
    }
    seen.dedup();
    assert_eq!(seen, [Page::Now, Page::Runs]);
}

#[test]
fn in_a_box_with_no_room_for_all_of_it_the_line_of_the_id_keeps_its_button() {
    let id = "4f2a9c01d7be";
    for (t, close, alone, cut) in [
        (Theme::plain(Scheme::Violet), 29, 21, 16),
        (Theme::plain(Scheme::Violet).on_console(), 29, 22, 21),
    ] {
        let line = |width| plain(&run_id_line(&t, id, (width, 13)).spans);
        let button = if t.has_signs() { "⧉ i" } else { "[copy] i" };
        assert_eq!(line(40), format!("Run ID       {id}  {button}"));
        assert_eq!(line(close), format!("Run ID {id}  {button}"));
        assert_eq!(line(alone), format!("{id}  {button}"));
        assert_eq!(line(cut), format!("{button} {id}"));
    }
}

#[test]
fn the_id_is_copied_by_a_click_in_a_small_and_in_a_large_panel() {
    let small = LEAST;
    for (width, height) in [small, (100, 30), (190, 50)] {
        let mut s = Stage::new(story());
        s.press("3 >harbor down");
        let screen = s.screen(width, height);
        s.did.clear();
        s.press("i");
        let keyed = std::mem::take(&mut s.did);
        let [Effect::Copy(id)] = keyed.as_slice() else {
            panic!("{keyed:?}");
        };
        let mut below = screen.lines().zip(0u16..);
        let mut below = below.by_ref().skip_while(|(l, _)| !l.contains("Details"));
        let row = below.find(|(l, _)| l.contains(id));
        let row = row
            .unwrap_or_else(|| panic!("{width} x {height}\n{screen}"))
            .1;
        let all = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        let on = |at: &(u16, u16)| s.app().button_at((*at).into()) == Some(Button::CopyId);
        let places: Vec<(u16, u16)> = all.filter(on).collect();
        assert!(!places.is_empty(), "{width} x {height}\n{screen}");
        for at in places {
            assert_eq!(at.1, row, "{width} x {height}\n{screen}");
            s.mouse(MouseEventKind::Down(MouseButton::Left), at);
            assert_eq!(
                std::mem::take(&mut s.did),
                keyed,
                "{width} x {height}: {at:?}"
            );
        }
    }
}

#[test]
fn a_run_that_goes_on_or_waits_with_an_older_fastgate_than_the_view_says_so() {
    let shown = |version: &str, keys: &str| {
        let mut doc = story();
        let Part::Read(queue) = &mut doc.queue else {
            panic!("a queue");
        };
        let running = queue.running.iter_mut().map(|run| &mut run.fastgate);
        let waiting = queue.waiting.iter_mut().map(|run| &mut run.fastgate);
        running
            .chain(waiting)
            .for_each(|own| *own = Some(version.into()));
        let mut s = Stage::new(doc);
        s.press(keys);
        s.screen(190, 50)
    };
    let (runs, waits) = (
        "0.1.99, older than this view's 0.1.230",
        "with the older fastgate 0.1.99",
    );
    for (keys, said) in [("1 up", runs), ("1", waits)] {
        let screen = shown("0.1.99", keys);
        assert!(screen.contains(said), "{keys}\n{screen}");
        for other in ["0.1.230", "0.2.0"] {
            let screen = shown(other, keys);
            assert!(!screen.contains(" older "), "{keys} {other}\n{screen}");
        }
    }
}

#[test]
fn the_details_of_a_run_say_its_version_and_unknown_where_nothing_says_it() {
    let version = |doc: Status, keys: &str| -> String {
        let mut s = Stage::new(doc);
        s.press(keys);
        let screen = s.screen(190, 50);
        let line = screen.lines().find(|l| l.contains("Fastgate  "));
        let line = line.unwrap_or_else(|| panic!("{keys}\n{screen}"));
        let (_, said) = line.split_once("Fastgate  ").expect("found");
        said.split_whitespace().next().expect("a word").to_owned()
    };
    // A run that goes on, and one that ended.
    for keys in ["1 up", "3 >harbor down"] {
        assert_eq!(version(story(), keys), "0.1.230", "{keys}");
    }
    let mut old = story();
    let Part::Read(queue) = &mut old.queue else {
        panic!("a queue");
    };
    queue.running.iter_mut().for_each(|run| run.fastgate = None);
    let Part::Read(commands) = &mut old.commands else {
        panic!("runs");
    };
    commands
        .runs
        .iter_mut()
        .for_each(|run| run.fastgate = "unknown".into());
    for keys in ["1 up", "3 >harbor down"] {
        assert_eq!(version(old.clone(), keys), "unknown", "{keys}");
    }
}
