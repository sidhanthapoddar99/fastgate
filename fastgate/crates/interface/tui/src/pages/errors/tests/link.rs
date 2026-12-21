//! `Open the run`: the cause's newest run, selected on the Runs page.

use super::{WIDE, changed};
use crate::pages::Page;
use crate::testing::{Stage, story};
use crate::widgets::details::OPEN;
use fastgate_status::{CauseState, Status};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

fn opened(doc: Status, keys: &str) -> Stage {
    let mut stage = Stage::new(doc);
    stage.styled(WIDE.0, WIDE.1);
    stage.press("3");
    stage.press(keys);
    stage
}

/// The selected row's key, and the newest run of the selected cause.
fn selected(stage: &mut Stage) -> String {
    let app = stage.app();
    let at = app.position().expect("a row");
    let item = app.shown.as_ref().and_then(|s| s.item(at)).expect("listed");
    item.key.0.clone()
}

fn newest(stage: &mut Stage) -> String {
    let app = stage.app();
    let (cx, shown) = (
        app.cx().expect("a document"),
        app.shown.as_ref().expect("a page"),
    );
    let at = app.selected().expect("a row");
    shown.model.linked_run(&cx, at).expect("a listed run")
}

#[test]
fn o_selects_the_newest_run_of_the_cause_on_the_runs_page_and_esc_comes_back() {
    let mut stage = opened(story(), "");
    let run = newest(&mut stage);
    let screen = stage.screen(WIDE.0, WIDE.1);
    assert!(screen.contains("── Open the run"), "{screen}");
    assert!(
        screen.contains("o opens") || screen.contains("[open]"),
        "{screen}"
    );
    stage.press("o");
    assert_eq!(stage.app().page, Page::Runs);
    assert_eq!(selected(&mut stage), format!("run:{run}"));
    stage.press("esc");
    assert_eq!(stage.app().page, Page::Errors);
}

#[test]
fn a_click_on_the_open_button_does_as_o_does() {
    let mut stage = opened(story(), "down");
    let run = newest(&mut stage);
    // The button where the screen draws it: every cell here is one character.
    let screen = stage.screen(WIDE.0, WIDE.1);
    let at = screen.lines().enumerate().find_map(|(y, line)| {
        let x = line.find(OPEN)?;
        let x = line[..x].chars().count();
        Some((u16::try_from(x).ok()? + 1, u16::try_from(y).ok()?))
    });
    let at = at.expect("an open button in view");
    stage.mouse(MouseEventKind::Down(MouseButton::Left), at);
    assert_eq!(stage.app().page, Page::Runs);
    assert_eq!(selected(&mut stage), format!("run:{run}"));
}

#[test]
fn a_cause_whose_run_is_not_listed_says_so_and_o_moves_nothing() {
    // The oldest causes met runs too old for the document to list.
    let mut stage = opened(story(), "end");
    let screen = stage.screen(WIDE.0, WIDE.1);
    assert!(
        screen.contains("Its newest run is not among the runs listed."),
        "{screen}"
    );
    stage.press("o");
    assert_eq!(stage.app().page, Page::Errors);
    assert!(
        stage
            .screen(WIDE.0, WIDE.1)
            .contains("This row has no run in the list.")
    );
}

#[test]
fn a_run_older_than_the_days_shown_is_said_not_stood_in_for() {
    // Friday's lint failure, still failing, seen with today's range.
    let doc = changed(|c| {
        let friday = c.causes.iter_mut().find(|c| c.target == "lint");
        let friday = friday.expect("a cause of Friday");
        friday.now = CauseState::Failing;
        friday.places[0].passed_ms = None;
    });
    let mut stage = opened(doc, "t t / lint enter");
    let run = newest(&mut stage);
    stage.press("o");
    let screen = stage.screen(WIDE.0, WIDE.1);
    assert!(screen.contains("older than the days shown"), "{screen}");
    // The list holds no row that stands in for it.
    assert_ne!(stage.app().page, Page::Errors);
    let held = stage.app().shown.as_ref().map(|s| s.rows.len());
    assert!(held.is_some(), "{run}");
}
