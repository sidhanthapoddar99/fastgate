//! Each stored suggestion's history and status, and the key that moves it.

use super::{ROOMY, at, marked, on, rows, said, stored};
use crate::app::{Effect, Msg, Work};
use crate::testing::story;

const SPLIT: &str = "Split queue admission";

fn row(screen: &str, what: &str) -> String {
    let rows = rows(screen);
    let found = rows.into_iter().find(|row| row.contains(what));
    found.unwrap_or_else(|| panic!("no row says {what}: {screen}"))
}

#[test]
fn a_stored_one_has_a_status_and_one_of_the_last_days_has_none() {
    let screen = at(&story(), "");
    assert!(row(&screen, SPLIT).contains("in progress"), "{screen}");
    let slower = row(&screen, "slowdown in api");
    assert!(slower.contains("not addressed"), "{screen}");
    for what in ["fastgate set the end", "Delete the builds"] {
        assert!(row(&screen, what).contains('—'), "{screen}");
    }
}

#[test]
fn x_moves_a_stored_status_on_and_the_row_shows_it() {
    let mut stage = marked(&story(), SPLIT);
    for (want, words) in [
        ("fixed", "fixed"),
        ("dropped", "dropped"),
        ("not-started", "not started"),
        ("in-progress", "in progress"),
    ] {
        stage.did.clear();
        stage.press("x");
        let marks: Vec<&Effect> = (stage.did.iter())
            .filter(|effect| matches!(effect, Effect::Work(Work::Mark { .. })))
            .collect();
        let [
            Effect::Work(Work::Mark {
                project,
                key,
                status,
            }),
        ] = marks[..]
        else {
            panic!("one mark: {:?}", stage.did);
        };
        assert_eq!((status.as_str(), project.as_str()), (want, super::FASTGATE));
        assert!(key.starts_with("FG6910:test:fastgate:"), "{key}");
        let screen = stage.screen(ROOMY.0, ROOMY.1);
        assert!(row(&screen, SPLIT).contains(words), "{screen}");
        let notice = format!("5a1c09e2 is {words}.");
        assert!(screen.contains(&notice), "{screen}");
    }
}

#[test]
fn a_closed_one_goes_after_the_open_ones_and_wins_nothing() {
    for closed in ["fixed", "dropped", "gone"] {
        let mut doc = story();
        for tracked in stored(&mut doc)
            .projects
            .iter_mut()
            .flat_map(|p| &mut p.tracked)
        {
            if tracked.key.contains("admission") {
                tracked.status = closed.into();
            }
        }
        let screen = at(&doc, "");
        let rows = rows(&screen);
        let last = rows.last().expect("rows");
        assert!(last.contains(SPLIT) && last.ends_with('—'), "{screen}");
        assert!(screen.contains("open and 1 closed"), "{screen}");
        // Nobody's analysis finds it any more, so it is only counted.
        for project in &mut stored(&mut doc).projects {
            project
                .suggestions
                .retain(|s| !s.message.starts_with(SPLIT));
        }
        let screen = at(&doc, "");
        assert!(!screen.contains("admission"), "{screen}");
        let help = said(&at(&doc, "?"));
        assert!(
            help.contains("1 closed one that no analysis finds"),
            "{help}"
        );
    }
}

#[test]
fn an_open_one_that_the_last_analysis_missed_stands_by_its_key() {
    let mut doc = story();
    for project in &mut stored(&mut doc).projects {
        project.suggestions.clear();
    }
    let screen = at(&doc, "");
    let shown = row(&screen, "FG6910:test:fastgate:");
    assert!(shown.contains("in progress"), "{screen}");
}

#[test]
fn x_on_one_that_the_runs_show_says_why_it_has_no_status() {
    let mut stage = marked(&story(), "Delete the builds");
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
    let row = row(&screen, SPLIT);
    assert!(row.contains("unknown") && !row.contains("not started"));
}

#[test]
fn the_detail_has_a_line_for_each_fact_of_its_history() {
    let screen = marked(&story(), SPLIT).screen(ROOMY.0, ROOMY.1);
    for says in [
        "│ Status     in progress. x sets it",
        "│ Its ID     5a1c09e2",
        "│ Seen       6 times since Tue",
        "│ How sure   at most",
    ] {
        assert!(screen.contains(says), "{says}\n{screen}");
    }
}
