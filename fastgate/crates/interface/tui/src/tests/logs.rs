//! The log of an opened run.

use super::said;
use crate::app::log::LogState;
use crate::app::opened::{BEFORE, Opened, Pane};
use crate::testing::{Stage, story};

/// The gate of the story whose `api` failed, with its log.
const OPEN: &str = "3 >harbor / slot-3 space failed space gate enter enter";

fn run(s: &mut Stage) -> &Opened {
    s.app().mode.opened().expect("a run is open")
}

/// The log's line at the place the view went to.
fn at_failure(s: &mut Stage) -> String {
    let run = run(s);
    let log = run.log.read().expect("its log");
    log.line(run.top + BEFORE).to_owned()
}

#[test]
fn a_failed_run_opens_at_its_first_failure_however_long_the_log() {
    let mut s = Stage::new(story());
    s.press("3 >harbor / web enter enter");
    assert!(
        matches!(run(&mut s).log, LogState::Missing(_)),
        "no log is kept"
    );
    s.press("esc");
    s.press(&format!("/ ctrl+u esc {OPEN}"));
    let line = at_failure(&mut s);
    assert!(
        line.contains("crates/api/tests/projects.rs:161:9"),
        "{line}"
    );
    assert!(run(&mut s).top > 4_000, "it lies past the first 64 KiB");
}

#[test]
fn f_and_n_go_round_and_the_second_says_so() {
    let mut s = Stage::new(story());
    s.press(OPEN);
    let first = run(&mut s).top;
    s.press("home f");
    assert_eq!(
        run(&mut s).top,
        first,
        "one failure, so it is the next one again"
    );
    s.press("/ rename enter");
    let hits = run(&mut s).hits().len();
    assert!(hits > 1);
    for _ in 1..hits {
        s.press("n");
        assert_eq!(said(s.app()), "");
    }
    s.press("n");
    assert_eq!(said(s.app()), "Back to the first match.");
    s.press("N");
    assert_eq!(said(s.app()), "Back to the last match.");
    s.press("/ ctrl+u zzz enter n");
    assert_eq!(said(s.app()), "The log does not hold this text.");
}

#[test]
fn an_answer_for_a_target_that_was_left_is_dropped() {
    let mut s = Stage::new(story());
    s.slow = true;
    s.press(OPEN);
    assert!(matches!(run(&mut s).log, LogState::Reading { .. }));
    s.press("tab");
    let target = run(&mut s).target;
    let name = run(&mut s).targets()[target].name.to_owned();
    assert_ne!(name, "api");
    s.answer();
    // The story has no log of the other target, so api's lines must not stand in its place.
    assert!(matches!(run(&mut s).log, LogState::Missing(_)), "{name}");
}

#[test]
fn a_change_of_size_keeps_the_first_line() {
    let mut s = Stage::new(story());
    s.press(OPEN);
    let top = run(&mut s).top;
    for (w, h) in [(80, 24), (200, 60), (60, 10), (120, 40)] {
        s.styled(w, h);
        assert_eq!(run(&mut s).top, top, "{w} by {h}");
    }
    s.press("end");
    let lines = run(&mut s).log.read().expect("its log").lines();
    assert!(
        run(&mut s).top < lines,
        "the end is full of lines, not empty"
    );
    assert!(run(&mut s).top + 40 > lines);
}

#[test]
fn esc_undoes_the_search_then_the_log_alone_then_the_run() {
    let mut s = Stage::new(story());
    s.press(&format!("{OPEN} enter / panicked enter"));
    assert_eq!(run(&mut s).pane, Pane::LogOnly);
    s.press("esc");
    let open = run(&mut s);
    assert_eq!((open.find.as_str(), open.pane), ("", Pane::LogOnly));
    s.press("esc");
    assert_eq!(run(&mut s).pane, Pane::Whole);
    s.press("esc");
    assert!(s.app().mode.opened().is_none());
    assert_eq!(
        s.app().state().find,
        "slot-3 failed gate",
        "the page is as it was left"
    );
}

#[test]
fn tab_goes_through_the_targets_in_the_order_they_started() {
    let mut s = Stage::new(story());
    s.press(OPEN);
    let names: Vec<String> = run(&mut s)
        .targets()
        .iter()
        .map(|t| t.name.into())
        .collect();
    assert_eq!(names, ["api", "web", "lint"], "the reused ones did not run");
    s.press("backtab");
    assert_eq!(run(&mut s).target, 2);
    s.press("f");
    assert_eq!(said(s.app()), "This check has no failure.");
}

#[test]
fn a_search_says_no_match_only_after_the_log_was_read() {
    let mut s = Stage::new(story());
    s.slow = true;
    s.press(&format!("{OPEN} / zzz enter"));
    let screen = s.screen(120, 40);
    assert!(screen.contains("reading the log"), "{screen}");
    assert!(!screen.contains("no match"), "{screen}");
    s.answer();
    assert!(s.screen(120, 40).contains("no match"));
    // The other target has no log.
    s.press("tab");
    s.answer();
    let screen = s.screen(120, 40);
    assert!(screen.contains("no log to search"), "{screen}");
}
