//! Where the view was left: what counts as a change of it, and that a later view opens there.

use super::{chosen, place, said};
use crate::app::opened::What;
use crate::app::{Effect, Msg};
use crate::model::look::Tab;
use crate::model::totals::Range;
use crate::pages::Page;
use crate::testing::{Stage, story};

/// Every place that the view asked to keep, in order.
fn kept(stage: &Stage) -> Vec<String> {
    let did = stage.did.iter();
    let places = did.filter_map(|effect| match effect {
        Effect::KeepPlace(place) => Some(place.clone()),
        _ => None,
    });
    places.collect()
}

fn last(stage: &Stage) -> String {
    kept(stage).pop().expect("a place was kept")
}

/// A view that reads its documents, after these keys, with nothing kept yet.
fn at(keys: &str) -> Stage {
    let mut s = Stage::new(story());
    s.screen(120, 40);
    s.press(keys);
    s.did.clear();
    s
}

/// A later view that opens at `place`, before its first document.
fn opening(place: &str) -> Stage {
    let mut s = Stage::reading();
    s.did.clear();
    s.send(Msg::CameBack(place.to_owned()));
    s
}

/// The same once it read its documents.
fn later(place: &str) -> Stage {
    let mut s = opening(place);
    s.first(crate::testing::fresh());
    s.document(story());
    s
}

fn run_of(stage: &mut Stage) -> Option<String> {
    match &stage.app().mode.opened()?.what {
        What::Run(run) => Some(run.id.clone()),
        What::Cause(_) => None,
    }
}

#[test]
fn every_page_is_kept_when_it_opens_and_a_later_view_opens_on_it() {
    // In the menu, Tab goes through every page.
    let mut s = at("1 esc");
    for page in Page::ALL.into_iter().skip(1) {
        s.press("tab");
        assert_eq!(s.app().page, page);
        assert_eq!(later(&last(&s)).app().page, page);
    }
    assert_eq!(kept(&s).len(), Page::ALL.len() - 1, "each page once");
}

/// The answers come one after another, and each may fail.
#[test]
fn a_settings_page_is_drawn_whatever_was_read_so_far() {
    use crate::testing::{catalogue, choices};
    for page in Page::ALL.into_iter().filter(|page| page.is_setup()) {
        for read in [Ok(catalogue::story()), Err("no such file".to_owned())] {
            let mut s = Stage::reading();
            s.app().page = page;
            s.app().offered = crate::cx::Offered::Reading;
            s.app().catalogue = crate::cx::Catalogued::Reading;
            s.document(story());
            s.screen(120, 40);
            s.send(Msg::Offered(Ok(choices::all())));
            s.screen(120, 40);
            s.send(Msg::Catalogue(read));
            s.screen(120, 40);
        }
    }
}

#[test]
fn the_tab_the_time_the_project_the_search_and_the_run_are_kept_too() {
    let mut s = at("7 >* v v t");
    s.press("n");
    let mut then = later(&last(&s));
    let scope = |s: &mut Stage| (s.app().scope.look.tab, s.app().scope.range);
    assert_eq!(scope(&mut then), (Tab::Machine, scope(&mut s).1));
    assert_ne!(scope(&mut s).1, Range::Week, "t chose another");
    assert_eq!(then.app().scope.narrowed, s.app().scope.narrowed);

    let mut s = at("3 >harbor");
    s.press("/ gate enter");
    let mut then = later(&last(&s));
    assert!(place(&mut s).1.is_some(), "a project is open");
    assert_eq!(place(&mut then), place(&mut s));

    let mut s = at("3 >harbor down down");
    s.press("enter");
    let run = run_of(&mut s);
    assert!(run.is_some(), "a run is open");
    assert_eq!(run_of(&mut later(&last(&s))), run);
    s.press("esc");
    assert_eq!(run_of(&mut later(&last(&s))), None, "it was closed");
}

#[test]
fn code_quality_keeps_its_own_tab_and_days() {
    let mut stage = at("@Code_quality >fastgate");
    stage.press("t v");
    let mut again = later(&last(&stage));
    assert_eq!(again.app().scope.look.days, crate::model::look::Days::Week);
    let screen = again.screen(80, 24);
    assert!(screen.contains("[365 days]"), "{screen}");
    assert!(screen.contains("[Together]"), "{screen}");
}

#[test]
fn a_row_a_line_the_mouse_or_time_that_moves_keeps_nothing() {
    use ratatui::crossterm::event::MouseEventKind::{Moved, ScrollDown};
    for keys in ["3 >harbor", "3 >harbor enter", "4", "6"] {
        let mut s = at(keys);
        let before = chosen(&mut s);
        s.press("down down up down");
        s.mouse(ScrollDown, (60, 20));
        s.mouse(Moved, (60, 21));
        s.wait(5_000);
        s.document(story());
        s.press("?");
        s.press("esc");
        assert!(kept(&s).is_empty(), "{keys}: {:?}", kept(&s));
        if keys == "2" {
            assert_ne!(chosen(&mut s), before, "the row did move");
        }
    }
}

#[test]
fn a_view_that_nobody_touches_keeps_nothing() {
    let run = {
        let mut s = at("3 >harbor down");
        s.press("enter");
        last(&s)
    };
    // The run opens again by itself, and that is where the view was left already.
    for place in ["", "page=Disk\n", "page=Horoscope\nstar=9\n", run.as_str()] {
        let mut s = later(place);
        for _ in 0..6 {
            s.wait(1_000);
            s.document(story());
        }
        assert!(kept(&s).is_empty(), "{place:?}: {:?}", kept(&s));
    }
}

#[test]
fn a_person_who_goes_on_before_the_run_is_there_does_not_get_it_the_next_time() {
    let mut s = at("3 >harbor down");
    s.press("enter");
    let mut s = opening(&last(&s));
    s.press("down");
    s.document(story());
    let place = last(&s);
    assert!(place.contains("page=Runs\n"), "{place}");
    assert!(!place.contains("run="), "{place}");
}

#[test]
fn a_project_whose_records_are_gone_does_not_leave_the_view_empty() {
    let mut s = later("page=Runs\nproject=gone-0123456789ab\n");
    assert_eq!(s.app().page, Page::Runs);
    assert_eq!(s.app().scope.project(), None);
    assert!(!super::listed(&mut s).is_empty(), "every project's runs");
    assert_eq!(said(s.app()), "");
}
