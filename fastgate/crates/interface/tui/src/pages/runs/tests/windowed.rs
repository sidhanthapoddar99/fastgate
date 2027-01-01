//! A list longer than a window: the view holds only the runs about the ones on the screen, and
//! asks the store for the next window as the selection nears an edge of them.

use super::commands;
use crate::pages::runs::window::AROUND;
use crate::testing::{Stage, quiet, story};
use fastgate_status::{RunsAnchor, Status};

pub(super) const RUNS: usize = 500;

/// The story with nothing in line and `RUNS` runs, ten seconds apart, newest first: `w0` is the
/// newest.
pub(super) fn many() -> Status {
    let mut doc = quiet(story());
    let c = commands(&mut doc);
    let first = c.runs.first().expect("a run").clone();
    c.runs = (0..RUNS)
        .map(|n| {
            let mut run = first.clone();
            run.id = format!("w{n}");
            run.commit = Some(format!("k{n}"));
            run.started_ms = crate::testing::NOW - 60_000 - 10_000 * n as i64;
            run
        })
        .collect();
    doc
}

pub(super) fn selected(s: &mut Stage) -> String {
    let app = s.app();
    let shown = app.shown.as_ref().expect("a page");
    let at = app.position().expect("a selected row");
    shown.item(at).expect("its item").key.0.clone()
}

/// What the page holds: how many rows, where they start and how many the list has.
pub(super) fn holds(s: &mut Stage) -> (usize, usize, usize) {
    let shown = s.app().shown.as_ref().expect("a page");
    let paged = shown.paged().expect("a list read in windows");
    (shown.rows.len(), paged.offset, paged.total)
}

#[test]
fn every_run_is_counted_and_only_a_window_of_them_is_held() {
    let mut s = Stage::new(many());
    s.press("3 >harbor");
    assert_eq!(holds(&mut s), (2 * AROUND + 1, 0, RUNS));
    let screen = s.screen(120, 40);
    assert!(screen.contains("of 500"), "{screen}");
    assert!(!screen.contains("are listed"), "{screen}");
}

#[test]
fn end_selects_the_oldest_run_of_the_whole_list() {
    let mut s = Stage::new(many());
    s.press("3 >harbor end");
    assert_eq!(selected(&mut s), format!("run:w{}", RUNS - 1));
    let (rows, offset, total) = holds(&mut s);
    assert_eq!(offset + rows, total, "the window reaches the bottom");
    s.press("home");
    assert_eq!(selected(&mut s), "run:w0");
    assert_eq!(holds(&mut s).1, 0);
}

#[test]
fn moving_down_past_the_runs_read_keeps_each_run_in_its_place() {
    let mut s = Stage::new(many());
    s.press("3 >harbor");
    for n in 1..=300 {
        s.press("down");
        assert_eq!(selected(&mut s), format!("run:w{n}"), "after {n} rows down");
    }
    let asked = s.app().runs_asked.clone().expect("asked");
    assert!(matches!(asked.anchor, RunsAnchor::Run(_)), "{asked:?}");
    let (rows, offset, _) = holds(&mut s);
    assert!(offset > 0 && (offset..offset + rows).contains(&300));
    for n in (250..300).rev() {
        s.press("up");
        assert_eq!(selected(&mut s), format!("run:w{n}"));
    }
}

#[test]
fn find_asks_the_store_and_counts_against_every_run() {
    let mut s = Stage::new(many());
    s.press("3 >harbor / k49 enter");
    // k49 and k490 to k499.
    assert_eq!(holds(&mut s), (11, 0, 11));
    let screen = s.screen(120, 40);
    assert!(screen.contains("11 of 500 match"), "{screen}");
}

#[test]
fn enter_opens_a_run_past_the_newest_the_document_lists() {
    let mut doc = many();
    commands(&mut doc).listed.limit = 10;
    let mut s = Stage::new(doc);
    s.press("3 >harbor end enter");
    let crate::app::mode::Mode::Opened(opened) = &s.app().mode else {
        panic!("the run opens: {:?}", s.app().notice);
    };
    let crate::app::opened::What::Run(run) = &opened.what else {
        panic!("a run opens");
    };
    assert_eq!(run.id, format!("w{}", RUNS - 1));
}

#[test]
fn a_failure_text_of_the_window_has_no_colour_codes_in_the_list_and_in_the_run() {
    let mut doc = story();
    let c = commands(&mut doc);
    let failed = |r: &&fastgate_status::CommandRun| !r.failures.is_empty();
    let mut run = c.runs.iter().find(failed).expect("a failed run").clone();
    run.failures.truncate(1);
    let first = &mut run.failures[0];
    first.why = Some("\u{1b}[31mexpected 1\u{1b}[0m, got 2".into());
    first.cause = vec!["#x1B[31mexpected 1#x1B[0m, got 2".into()];
    c.runs = vec![run];
    let mut s = Stage::new(doc);
    s.press("3 >harbor");
    let list = s.screens(160, 48);
    s.press("enter");
    for screen in [list, s.screen(160, 48)] {
        assert!(screen.contains("expected 1, got 2"), "{screen}");
        assert!(!screen.contains("[31m"), "{screen}");
    }
}
