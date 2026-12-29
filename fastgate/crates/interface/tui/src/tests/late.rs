//! A document that does not come, and one that comes again.

use super::place;
use crate::app::{Ask, Effect};
use crate::pages::Page;
use crate::testing::{Stage, blank, story};

#[test]
fn five_seconds_without_a_document_are_said_and_one_takes_it_back() {
    let mut s = Stage::new(story());
    s.wait(4_900);
    assert!(!s.screen(120, 40).contains("s old."));
    s.wait(9_100);
    let screen = s.screen(120, 40);
    let line = "! These numbers are 14s old. fastgate has not answered since 14:32:07.";
    // In the empty row between the title and the filter line, right of the menu.
    let gap = |screen: &str| {
        let row = screen.lines().nth(2).unwrap_or_default();
        row.rsplit('│').next().unwrap_or_default().trim().to_owned()
    };
    assert_eq!(gap(&screen), line);
    assert_eq!(gap(&s.screen(80, 24)), "! These numbers are 14s old.");
    s.document(story());
    assert_eq!(gap(&s.screen(120, 40)), "");
}

#[test]
fn a_wall_clock_that_is_set_makes_nothing_late() {
    let mut s = Stage::new(story());
    s.set_clock(86_400_000);
    s.wait(1_000);
    assert!(!s.screen(120, 40).contains("s old."));
    s.set_clock(-3 * 86_400_000);
    s.wait(4_000);
    assert!(s.screen(120, 40).contains("s old."));
}

#[test]
fn time_stands_still_on_a_late_page() {
    let mut s = Stage::new(story());
    s.wait(3_000);
    let now = |s: &mut Stage| s.app().cx().expect("a document").now_ms;
    let at = story().at_ms;
    assert_eq!(now(&mut s), at + 3_000);
    s.wait(10_000);
    assert_eq!(
        now(&mut s),
        at,
        "a running run's time does not go on by itself"
    );
}

#[test]
fn before_the_first_document_the_digits_and_q_work() {
    let mut s = Stage::reading().takes(crate::copy::Takes::Maybe);
    assert!(s.screen(120, 40).contains("Reading…"));
    s.wait(6_000);
    s.press("4 / p ? enter c esc t");
    assert!(s.screen(120, 40).contains("Still reading after 6s."));
    assert_eq!(place(&mut s).0, Page::Errors);
    s.press("esc q");
    assert_eq!(s.did.last(), Some(&Effect::Quit));
    s.first(story());
    assert!(s.screen(120, 40).contains("dev-desktop"));
    s.press("3 >harbor");
    s.first(blank());
    assert!(
        !s.screen(120, 40).contains("the store is locked"),
        "it takes no other's place"
    );
}

#[test]
fn a_day_at_rest_draws_at_most_once_a_second() {
    let mut s = Stage::new(story());
    s.app().take_dirty();
    let (mut drawn, seconds) = (0, 2_000);
    for _ in 0..seconds {
        // The document comes just after the clock's second, and the tick of its own after it.
        for (wait, came) in [(20, true), (30, false), (950, false)] {
            s.wait(wait);
            if came {
                s.document(story());
            }
            drawn += u32::from(wait < 950 && s.app().take_dirty());
        }
    }
    assert!(drawn <= seconds + 1, "{drawn} frames in {seconds} seconds");
}

#[test]
fn the_case_lists_are_read_only_while_speed_is_open() {
    let mut s = Stage::new(story());
    // The list of projects shows no case.
    s.press("5 >harbor 6");
    let asked: Vec<&Effect> = s
        .did
        .iter()
        .filter(|e| matches!(e, Effect::Ask(Ask::Cases(_))))
        .collect();
    assert_eq!(
        asked,
        [
            &Effect::Ask(Ask::Cases(true)),
            &Effect::Ask(Ask::Cases(false))
        ]
    );
}

#[test]
fn the_sums_behind_activity_are_read_only_while_it_is_open() {
    let mut s = Stage::new(story());
    // Its tabs and its days are not a new page, so they ask for nothing.
    s.press("7 v t 1");
    let asked: Vec<&Effect> = s
        .did
        .iter()
        .filter(|e| matches!(e, Effect::Ask(Ask::Activity(_))))
        .collect();
    assert_eq!(
        asked,
        [
            &Effect::Ask(Ask::Activity(true)),
            &Effect::Ask(Ask::Activity(false))
        ]
    );
}
