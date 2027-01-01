//! The mark stays on what it is on.

use super::{chosen, listed, said};
use crate::testing::{HARBOR, Stage, long, quiet, story};
use fastgate_status::{CommandRun, Part, Status};

fn runs(doc: &mut Status) -> &mut Vec<CommandRun> {
    match &mut doc.commands {
        Part::Read(c) => &mut c.runs,
        _ => panic!("the story has its commands"),
    }
}

/// The story with nothing in line, after one more command ended.
fn one_more() -> Status {
    let mut doc = quiet(story());
    let runs = runs(&mut doc);
    let mut new = runs[0].clone();
    new.id = "new".into();
    new.started_ms = runs[0].started_ms + 60_000;
    runs.insert(0, new);
    doc
}

#[test]
fn a_new_run_above_a_chosen_row_does_not_take_its_mark() {
    let mut s = Stage::new(quiet(story()));
    s.press("3 >harbor down down");
    let before = chosen(&mut s);
    s.document(one_more());
    assert_eq!(chosen(&mut s), before);
    assert_eq!(s.app().position(), Some(3), "it moved down by one");
}

#[test]
fn the_first_row_follows_what_is_new_until_a_person_picks_one() {
    let mut s = Stage::new(quiet(story()));
    s.press("3 >harbor");
    s.document(one_more());
    assert_eq!(chosen(&mut s), "run:new");
    s.document(quiet(story()));
    s.press("down up");
    let first = chosen(&mut s);
    s.document(one_more());
    assert_eq!(
        chosen(&mut s),
        first,
        "the first row was picked, so it stays"
    );
    s.press("home");
    assert_eq!(chosen(&mut s), "run:new", "Home follows again");
}

#[test]
fn a_waiting_run_that_starts_keeps_the_mark() {
    let mut s = Stage::new(story());
    let web = chosen(&mut s);
    s.press("down up");
    assert_eq!(chosen(&mut s), web);
    let mut doc = story();
    let Part::Read(queue) = &mut doc.queue else {
        panic!("the story has its queue");
    };
    let waited = queue.waiting.remove(0);
    let mut started = queue.running[0].clone();
    (started.run, started.target) = (waited.run, waited.target);
    queue.running.push(started);
    s.document(doc);
    assert_eq!(chosen(&mut s), web);
}

#[test]
fn a_row_that_goes_gives_the_one_in_its_place_and_says_so() {
    let mut s = Stage::new(quiet(story()));
    s.press("3 >harbor down down");
    let next = listed(&mut s)[3].clone();
    let mut doc = quiet(story());
    let harbor = |run: &CommandRun| run.project == HARBOR;
    let third = |doc: &mut Status| {
        let own = runs(doc).iter().enumerate().filter(|(_, run)| harbor(run));
        own.map(|(at, _)| at).nth(2).expect("three runs")
    };
    let at = third(&mut doc);
    runs(&mut doc).remove(at);
    s.document(doc.clone());
    assert_eq!(chosen(&mut s), next);
    assert!(said(s.app()).starts_with("The selected row is gone"));
    s.press("end");
    let last = runs(&mut doc).iter().rposition(harbor).expect("a run");
    runs(&mut doc).remove(last);
    s.document(doc.clone());
    assert_eq!(s.app().position(), Some(7), "the last row at the end");
    runs(&mut doc).clear();
    s.document(doc);
    assert_eq!(s.app().position(), None);
    s.press("down enter c / x enter esc s end");
}

#[test]
fn a_change_that_hides_the_row_starts_at_the_top_without_a_word() {
    for hide in ["t t", "/ zzz enter esc"] {
        let mut s = Stage::new(quiet(story()));
        s.press("3 >harbor end");
        s.press(hide);
        assert_eq!(s.app().position(), Some(0), "{hide}");
        assert_eq!(said(s.app()), "", "{hide}");
    }
}

#[test]
fn a_sort_goes_to_the_top_and_equal_rows_never_swap() {
    let mut s = Stage::new(quiet(long()));
    s.press("3 >harbor down down s");
    assert_eq!(s.app().position(), Some(0));
    let first = listed(&mut s);
    for _ in 0..10 {
        let mut doc = quiet(long());
        // The order in which the store gives them must not matter.
        runs(&mut doc).reverse();
        s.document(doc);
        assert_eq!(listed(&mut s), first);
        s.document(quiet(long()));
        assert_eq!(listed(&mut s), first);
    }
}

#[test]
fn a_screen_down_leaves_one_row_to_read_on_from() {
    let mut s = Stage::new(quiet(long()));
    s.styled(120, 40);
    s.press("3 >harbor");
    let last_shown = |s: &mut Stage| {
        let at = s.app().position();
        let body = crate::shell::layout::Body::of(s.app()).expect("a page");
        (body.top(), body.screen(at))
    };
    let (top, rows) = last_shown(&mut s);
    assert_eq!(top, 0);
    s.press("pgdn pgdn");
    assert_eq!(s.app().position(), Some(2 * (rows - 1)));
    s.press("end");
    let count = listed(&mut s).len();
    assert_eq!(s.app().position(), Some(count - 1));
    let (top, rows) = last_shown(&mut s);
    assert_eq!(top + rows, count, "the last row is in view");
}

#[test]
fn a_window_that_was_tiny_shows_the_same_rows_again() {
    let mut s = Stage::new(quiet(long()));
    s.styled(120, 40);
    s.press("3 >harbor");
    for _ in 0..30 {
        s.press("down");
    }
    for _ in 0..8 {
        s.press("up");
    }
    let before = s.screen(120, 40);
    s.screen(1, 1);
    assert_eq!(s.screen(120, 40), before);
}
