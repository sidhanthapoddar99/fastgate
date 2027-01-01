//! Each stored suggestion's history and status, and the key that moves it.

use super::{ROOMY, at, marked, on, said, signed, stored};
use crate::app::{Effect, Msg, Work};
use crate::testing::story;

/// The row whose way is the split of `queue admission`, which a person works on.
const SPLIT: &str = "fastgate: set the end";

fn row(screen: &str, what: &str) -> String {
    let rows = signed(screen);
    let found = rows.into_iter().find(|row| row.contains(what));
    found.unwrap_or_else(|| panic!("no row says {what}: {screen}"))
}

#[test]
fn a_row_has_a_sign_only_where_somebody_set_a_status() {
    let screen = at(&story(), "");
    assert!(row(&screen, SPLIT).starts_with("▸ "), "{screen}");
    let screen = at(&story(), ">harbor");
    let marked = row(&screen, "api: find why its time varies");
    assert!(marked.starts_with("! "), "{screen}");
    assert!(marked.ends_with("unknown"), "{screen}");
    for what in ["api: set the end", "api: slower since", "delete its builds"] {
        let row = row(&screen, what);
        assert!(row.starts_with(|c: char| c.is_alphanumeric()), "{row}");
    }
    let mut none = story();
    let projects = stored(&mut none).projects.iter_mut();
    for tracked in projects.flat_map(|p| &mut p.tracked) {
        (tracked.status, tracked.set) = ("not-started".into(), None);
    }
    let first = |doc| {
        let screen = at(doc, "");
        let head = screen.lines().find(|l| l.contains("SUGGESTION"));
        let head = head.and_then(|l| l.split('│').nth(3)).map(str::to_owned);
        head.expect("the heads").find("SUGGESTION")
    };
    assert!(first(&none) < first(&story()), "no sign, no column for it");
}

#[test]
fn x_moves_a_stored_status_on_and_the_row_shows_it() {
    let mut stage = marked(&story(), "fastgate", SPLIT);
    for (want, words) in [
        ("fixed", "fixed"),
        ("ignored", "ignored"),
        ("not-started", "not started"),
        ("in-progress", "in progress"),
    ] {
        stage.did.clear();
        stage.press("x");
        if want == "ignored" {
            stage.press("known enter");
        }
        let marks: Vec<&Effect> = (stage.did.iter())
            .filter(|effect| matches!(effect, Effect::Work(Work::Mark { .. })))
            .collect();
        let [
            Effect::Work(Work::Mark {
                project,
                key,
                status,
                reason,
            }),
        ] = marks[..]
        else {
            panic!("one mark: {:?}", stage.did);
        };
        assert_eq!((status.as_str(), project.as_str()), (want, super::FASTGATE));
        assert!(key.starts_with("FG6910:test:fastgate:"), "{key}");
        assert_eq!(reason.is_some(), want == "ignored", "{reason:?}");
        let screen = stage.screen(ROOMY.0, 90);
        let says = format!("Status {words}. x sets it Its ID 5a1c09e2");
        assert!(said(&screen).contains(&says), "{screen}");
        let notice = format!("5a1c09e2 is {words}.");
        assert!(screen.contains(&notice), "{screen}");
    }
}

/// The story with one suggestion alone, which a person set to `status`.
fn alone(status: &str) -> fastgate_status::Status {
    let mut doc = story();
    for project in &mut stored(&mut doc).projects {
        project.suggestions.retain(|s| s.target == "api");
        project.tracked.retain(|t| t.key.contains(":api:"));
        project.tracked.truncate(1);
        for tracked in &mut project.tracked {
            tracked.key = "FG6911:test:web:".into();
            tracked.status = status.into();
        }
        for found in &mut project.suggestions {
            (found.code, found.target) = ("FG6911".into(), "web".into());
        }
    }
    doc
}

#[test]
fn one_that_a_person_closed_stays_at_the_end_until_no_gate_finds_it() {
    let mut doc = alone("fixed");
    let screen = at(&doc, ">harbor");
    let rows = signed(&screen);
    let last = rows.last().expect("rows");
    assert!(last.contains("web: review its slowest cases"), "{screen}");
    assert!(last.ends_with('—'), "{screen}");
    assert!(screen.contains("open and 1 closed"), "{screen}");
    // Nobody's analysis finds it any more, so it is only counted.
    for project in &mut stored(&mut doc).projects {
        project.suggestions.clear();
    }
    let screen = at(&doc, ">harbor end");
    assert!(!screen.contains("web: review"), "{screen}");
    let why = "1 that the last gate did not find any more";
    assert!(said(&screen).contains(why), "{screen}");
    assert!(said(&at(&doc, ">harbor ?")).contains(why), "{screen}");
}

/// Somebody can look up what is ignored here and take it back, also once no gate finds it.
#[test]
fn one_that_a_person_ignores_stays_at_the_end_with_its_word() {
    let mut doc = alone("ignored");
    for is_found in [true, false] {
        if !is_found {
            for project in &mut stored(&mut doc).projects {
                project.suggestions.clear();
            }
        }
        let screen = at(&doc, ">harbor");
        let rows = signed(&screen);
        let last = rows.last().expect("rows");
        assert!(last.starts_with("ignored "), "{screen}");
        assert!(last.contains("web: review its slowest cases"), "{screen}");
        assert!(last.ends_with('—'), "{screen}");
        assert!(screen.contains("open and 1 ignored"), "{screen}");
    }
}

#[test]
fn an_open_one_that_the_last_analysis_missed_has_words_and_no_key() {
    let mut doc = alone("not-started");
    for project in &mut stored(&mut doc).projects {
        project.suggestions.clear();
    }
    let screen = at(&doc, ">harbor l end");
    row(&screen, "web: review its slowest cases");
    assert!(!screen.contains("FG69"), "{screen}");
    let says = "Last gate did not find it any more";
    assert!(said(&screen).contains(says), "{screen}");
}

#[test]
fn x_on_one_that_the_runs_show_says_why_it_has_no_status() {
    let mut stage = marked(&story(), "harbor", "delete its builds");
    stage.did.clear();
    stage.press("x");
    let marks = |effect: &Effect| matches!(effect, Effect::Work(Work::Mark { .. }));
    assert!(!stage.did.iter().any(marks), "{:?}", stage.did);
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    assert!(said(&screen).contains("so it has no status"), "{screen}");
}

#[test]
fn a_status_that_is_not_saved_says_why() {
    let mut stage = on(&story(), "");
    stage.send(Msg::Marked {
        status: "fixed".into(),
        saved: Err("the store is locked".into()),
    });
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    let says = "The status is not saved: the store is locked";
    assert!(screen.contains(says), "{screen}");
}

#[test]
fn a_status_word_this_view_does_not_know_reads_unknown() {
    let mut doc = story();
    for tracked in stored(&mut doc)
        .projects
        .iter_mut()
        .flat_map(|p| &mut p.tracked)
    {
        tracked.status = "snoozed".into();
    }
    let screen = at(&doc, "");
    assert!(row(&screen, SPLIT).starts_with("? "), "{screen}");
    assert!(
        said(&screen).contains("Status unknown. x sets it"),
        "{screen}"
    );
}

#[test]
fn the_detail_has_a_line_for_each_fact_of_its_history() {
    let screen = marked(&story(), "fastgate", SPLIT).screen(ROOMY.0, ROOMY.1);
    for says in [
        "│ Status     in progress. x sets it",
        "│ Its ID     5a1c09e2",
        "│ Seen       6 times since Tue",
        "│ How sure   at most",
    ] {
        assert!(screen.contains(says), "{says}\n{screen}");
    }
}
