//! What the log shows, and where it stands when it opens.

use super::{FULL, SIZES, SMALL, WIDE, friday, opened, rows, says, seen, text};
use crate::LogText;
use crate::app::log::{Log, MOST};
use crate::app::{Effect, Msg};
use crate::pages::opened;
use crate::shell::opened::Plan;

#[test]
fn the_count_of_log_lines_is_that_of_the_lines_drawn() {
    for size in SIZES {
        for keys in ["", "enter"] {
            let log = text(rows(4_000, Some(2_000)));
            let mut stage = opened(friday(|_| {}), size, Some(log));
            stage.press(keys);
            let screen = stage.screen(size.0, size.1);
            let seen = seen(&screen);
            let app = stage.app();
            let cx = app.cx().expect("a document");
            let run = app.mode.opened().expect("an opened run");
            let rows = opened::log_rows(&cx, run, Plan::of(&cx, run, size).log_room());
            assert_eq!(seen.len(), rows, "{size:?} {keys}\n{screen}");
            assert!(seen.contains(&2_000), "{size:?} {keys}\n{screen}");
        }
    }
}

#[test]
fn a_failure_far_before_the_end_of_the_log_is_shown() {
    let body = rows(4_000, Some(10));
    assert!(body.len() > 4 * 64 * 1024);
    let screen = opened(friday(|_| {}), FULL, Some(text(body))).screen(120, 40);
    says(&screen, &["row 00010", "✗ row 00010"]);
}

#[test]
fn a_failure_that_the_log_never_names_says_so() {
    let log = text("nothing to see\n".repeat(90));
    let screen = opened(friday(|_| {}), FULL, Some(log)).screen(120, 40);
    says(&screen, &["no line of it names this failure"]);
}

/// A log of which only the end was read.
fn cut(text: String) -> LogText {
    let whole = 5_000_000;
    assert!(whole > MOST as u64);
    LogText { text, whole }
}

#[test]
fn a_log_of_5_mb_says_that_only_its_end_is_shown() {
    let log = cut(rows(900, Some(500)));
    let screen = opened(friday(|_| {}), FULL, Some(log)).screen(120, 40);
    says(&screen, &["the last 4 MB of 5 MB"]);
    let row = log_of(&screen)
        .into_iter()
        .find(|l| l.contains("row 00500"));
    let row = row.expect("the failure").trim_start();
    assert!(row.starts_with("✗ row"), "a number would be wrong: {row}");
}

#[test]
fn a_failure_before_the_part_that_was_read_is_not_called_missing() {
    let log = cut("nothing to see\n".repeat(90));
    let mut stage = opened(friday(|_| {}), WIDE, Some(log));
    let screen = stage.screen(160, 48);
    says(&screen, &["the failure is not in this part of", "api.log"]);
    assert!(!screen.contains("no line of it names"), "{screen}");
    stage.press("f");
    says(&stage.screen(160, 48), &["not in the last 4 MB of its log"]);
}

/// The lines inside the log's box, under its head on the top edge.
fn log_of(screen: &str) -> Vec<&str> {
    let lines = screen.lines().map(str::trim_end);
    let from = lines.skip_while(|l| !l.contains("╭ Log of"));
    from.skip(1).map_while(super::inside).collect()
}

#[test]
fn a_failed_run_opens_with_its_failure_and_the_values_in_sight() {
    let place = "thread 'a' panicked at crates/api/tests/projects.rs:161:9:";
    let values = "assertion `left == right` failed\n  left: 500\n right: 200\n";
    let body = format!("{}{place}\n{values}{}", rows(500, None), rows(500, None));
    for size in SIZES {
        let screen = opened(friday(|_| {}), size, Some(text(body.clone())));
        let screen = screen.screen(size.0, size.1);
        let log = log_of(&screen);
        let at = log.iter().position(|l| l.contains("panicked at"));
        // Two lines above it, each of which can take two rows in a tall window.
        assert!(at.is_some_and(|at| at <= 4), "{size:?}\n{screen}");
        says(&screen, &["left: 500", "right: 200"]);
    }
}

#[test]
fn a_match_is_in_sight_in_a_small_window() {
    for size in [(80, 20), SMALL] {
        for doc in [friday(|_| {}), friday(|run| run.failures.clear())] {
            let body = format!("{}needle\n{}", rows(500, None), rows(500, None));
            let mut stage = opened(doc, size, Some(text(body)));
            stage.press("/ needle enter");
            let screen = stage.screen(size.0, size.1);
            let log = log_of(&screen);
            let at = log.iter().position(|l| l.starts_with(" ▸"));
            assert!(at.is_some_and(|at| at <= 2), "{size:?}\n{screen}");
        }
    }
}

#[test]
fn a_search_stays_on_in_the_log_of_the_next_target() {
    let mut stage = opened(friday(|_| {}), FULL, Some(text(rows(50, None))));
    stage.press("/ row enter tab");
    let asked = stage.did.iter().rev().find_map(|did| match did {
        Effect::ReadLog { ticket, .. } => Some(*ticket),
        _ => None,
    });
    let log = Log::new(text(format!("{}row 9\n", "quiet\n".repeat(80))));
    stage.send(Msg::Log {
        ticket: asked.expect("the next log was asked for"),
        read: Ok(log),
    });
    let screen = stage.screen(120, 40);
    says(&screen, &["row 9", "match 1 of 1"]);
}

#[test]
fn a_match_far_inside_a_long_line_is_on_the_screen() {
    let long = format!("{}needle{}", "x".repeat(50_000), "y".repeat(50_000));
    for size in SIZES {
        let mut stage = opened(friday(|_| {}), size, Some(text(format!("a\n{long}\nb\n"))));
        stage.press("/ needle enter");
        says(&stage.screen(size.0, size.1), &["…xxx", "xneedley"]);
    }
}

#[test]
fn the_two_values_of_a_test_have_one_colour() {
    let body = "at crates/api/tests/projects.rs:161:9:\n  left: 500\n right: 200\n";
    let stage = opened(friday(|_| {}), FULL, Some(text(body.into())));
    let buffer = stage.styled(120, 40);
    let colour = |word: &str| {
        let row = (0..40).find(|y| {
            let line: String = (0..120).map(|x| buffer[(x, *y)].symbol()).collect();
            line.contains(word)
        });
        let row = row.unwrap_or_else(|| panic!("no {word}"));
        let x = (0..120).find(|x| buffer[(*x, row)].symbol() == &word[..1]);
        buffer[(x.expect("the word"), row)].fg
    };
    assert_eq!(colour("left: 500"), colour("right: 200"));
}

#[test]
fn a_long_line_above_the_failure_does_not_hide_it() {
    let long = "x".repeat(5_000);
    let body = format!("{long}\n{long}\n{}", rows(3, Some(1)));
    for size in SIZES {
        let screen = opened(friday(|_| {}), size, Some(text(body.clone())));
        says(&screen.screen(size.0, size.1), &["row 00001"]);
    }
}

#[test]
fn end_shows_the_last_line_at_once_and_fills_the_screen() {
    for size in SIZES {
        for keys in ["", "enter "] {
            let mut stage = opened(friday(|_| {}), size, Some(text(rows(4_000, None))));
            stage.press(&format!("{keys}end"));
            let screen = stage.screen(size.0, size.1);
            let last = seen(&screen);
            assert_eq!(last.last(), Some(&3_999), "{size:?} {keys}\n{screen}");
            stage.press("down");
            assert_eq!(seen(&stage.screen(size.0, size.1)), last, "{size:?} {keys}");
            // One line earlier and the end is out of view, or it stood on the last row.
            stage.press("up");
            let up = seen(&stage.screen(size.0, size.1));
            assert_eq!(up.first(), last.first().map(|n| n - 1).as_ref());
        }
    }
}

#[test]
fn a_missing_log_says_why() {
    let gone = friday(|run| {
        for target in &mut run.targets {
            target.log = Some("/gone/api.log".into());
        }
    });
    says(
        &opened(gone, SMALL, None).screen(80, 24),
        &["This log is no longer on disk."],
    );
    let none = friday(|run| {
        run.targets.iter_mut().for_each(|t| t.log = None);
        run.failures.iter_mut().for_each(|f| f.log = None);
    });
    says(
        &opened(none, SMALL, None).screen(80, 24),
        &["This target kept no log."],
    );
}
