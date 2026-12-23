//! Each stored suggestion's history and status, and the key that moves it.

use super::{ROOMY, at, rows, said, stored};
use crate::app::{Effect, Msg, Work};
use crate::testing::{Stage, story};

/// The status of each row, the last words of its line.
fn statuses(screen: &str) -> Vec<String> {
    let rows = rows(screen);
    let last = |row: &String| {
        let words = [
            "not started",
            "in progress",
            "not addressed",
            "fixed",
            "dropped",
            "gone",
            "—",
        ];
        let found = words.into_iter().find(|w| row.ends_with(w));
        found
            .unwrap_or_else(|| panic!("no status: {row}"))
            .to_owned()
    };
    rows.iter().map(last).collect()
}

#[test]
fn the_table_has_project_test_suggestion_seen_evidence_and_status() {
    let screen = at(&story(), "7", ROOMY);
    let head = screen
        .lines()
        .find(|l| l.contains(" SUGGESTION "))
        .expect("the heads");
    let heads = [
        "PROJECT",
        "TEST",
        "SUGGESTION",
        "SEEN",
        "EVIDENCE",
        "STATUS",
    ];
    let at_ = heads.map(|h| head.find(h).unwrap_or_else(|| panic!("{h}: {head}")));
    assert!(at_.is_sorted(), "{head}");
    let rows = rows(&screen);
    let split = rows
        .iter()
        .find(|r| r.contains("Split"))
        .expect("the split");
    assert!(
        split.contains("fastgate") && split.contains("6× since"),
        "{split}"
    );
    // Speed's slowdown of api keeps the stored history of the analysis' own.
    let api = rows.iter().find(|r| r.contains(" api ")).expect("api");
    assert!(
        api.contains("38 full runs") && api.ends_with("not addressed"),
        "{api}"
    );
    // A folder is worked out by the page each time, so it has no status.
    let folder = rows
        .iter()
        .find(|r| r.contains("Delete builds"))
        .expect("a folder");
    assert!(folder.ends_with('—'), "{folder}");
}

#[test]
fn x_moves_a_stored_status_on_and_the_row_shows_it() {
    let mut s = Stage::new(story());
    s.styled(ROOMY.0, ROOMY.1);
    s.press("7 end");
    let before = statuses(&s.screen(ROOMY.0, ROOMY.1));
    assert_eq!(before.last().map(String::as_str), Some("in progress"));
    for (want, words) in [
        ("fixed", "fixed"),
        ("dropped", "dropped"),
        ("not-started", "not started"),
    ] {
        s.did.clear();
        s.press("x");
        let marks: Vec<&Effect> = s
            .did
            .iter()
            .filter(|e| matches!(e, Effect::Work(Work::Mark { .. })))
            .collect();
        let [
            Effect::Work(Work::Mark {
                project,
                key,
                status,
            }),
        ] = marks[..]
        else {
            panic!("one mark: {:?}", s.did);
        };
        assert_eq!(status, want);
        assert_eq!(project, super::FASTGATE);
        assert!(key.starts_with("FG6910:test:fastgate:"), "{key}");
        let screen = s.screen(ROOMY.0, ROOMY.1);
        assert!(statuses(&screen).contains(&words.to_owned()), "{screen}");
        assert!(
            screen.contains(&format!("5a1c09e2 is {words}.")),
            "{screen}"
        );
    }
}

#[test]
fn a_closed_suggestion_goes_after_the_open_ones() {
    for closed in ["dropped", "gone"] {
        let mut doc = story();
        for project in &mut stored(&mut doc).projects {
            for t in &mut project.tracked {
                if t.status == "not-started" {
                    t.status = closed.into();
                }
            }
        }
        let shown = statuses(&at(&doc, "7", ROOMY));
        assert_eq!(shown.last().map(String::as_str), Some(closed), "{shown:?}");
        assert_eq!(shown.iter().filter(|s| *s == closed).count(), 1);
    }
}

#[test]
fn x_on_one_the_page_works_out_says_why_it_has_no_status() {
    let mut s = Stage::new(story());
    s.press("7");
    let folder = rows(&s.screen(ROOMY.0, ROOMY.1))
        .iter()
        .position(|r| r.contains("Delete"));
    for _ in 0..folder.expect("a folder") {
        s.press("down");
    }
    s.did.clear();
    s.press("x");
    assert!(
        !s.did
            .iter()
            .any(|e| matches!(e, Effect::Work(Work::Mark { .. }))),
        "{:?}",
        s.did
    );
    let screen = s.screen(ROOMY.0, ROOMY.1);
    assert!(said(&screen).contains("so it has no status"), "{screen}");
}

#[test]
fn a_status_that_is_not_saved_says_why() {
    let mut s = Stage::new(story());
    s.press("7");
    s.send(Msg::Marked {
        status: "fixed".into(),
        saved: Err("the store is locked".into()),
    });
    let screen = s.screen(ROOMY.0, ROOMY.1);
    assert!(
        screen.contains("The status is not saved: the store is locked"),
        "{screen}"
    );
}

#[test]
fn a_status_word_this_view_does_not_know_reads_unknown() {
    let mut doc = story();
    for project in &mut stored(&mut doc).projects {
        for t in &mut project.tracked {
            t.status = "snoozed".into();
        }
    }
    let shown = statuses_or_unknown(&at(&doc, "7", ROOMY));
    assert!(shown.iter().any(|s| s == "unknown"), "{shown:?}");
    assert!(!shown.iter().any(|s| s == "not started"), "{shown:?}");
}

fn statuses_or_unknown(screen: &str) -> Vec<String> {
    let rows = rows(screen);
    let words = rows
        .iter()
        .map(|row| row.split_whitespace().last().unwrap_or("").to_owned());
    words.collect()
}

#[test]
fn the_detail_says_what_it_saves_or_why_nothing_says() {
    let mut s = Stage::new(story());
    s.press("7 end");
    let screen = said(&s.screen(ROOMY.0, ROOMY.1));
    assert!(
        screen.contains("Saves unknown. Nothing measured says what the other tests"),
        "{screen}"
    );
    assert!(screen.contains("Status in progress x sets it"), "{screen}");
    assert!(screen.contains("Seen 6× since"), "{screen}");
    s.press("home");
    let screen = said(&s.screen(ROOMY.0, ROOMY.1));
    assert!(screen.contains("Saves ~5m 16s a day"), "{screen}");
}
