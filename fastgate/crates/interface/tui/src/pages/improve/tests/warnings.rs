//! Warnings, and what somebody ignores.

use super::{FASTGATE, ROOMY, at, marked, on, rows, said, signed, stored};
use crate::app::{Effect, Work};
use crate::testing::{Stage, story};
use fastgate_diag::{Cost, Ignored, level::Level};
use fastgate_status::{Status, Told, Tracked};

/// A warning of the newest run, as the store has it.
fn warning(id: &str, code: &str, subject: &str, cost: Cost) -> Tracked {
    Tracked {
        key: format!("{code}:warning::{subject}"),
        id: id.into(),
        level: Level::Warning,
        status: "not-started".into(),
        seen: 2,
        missing: 0,
        first_ms: 1,
        first: None,
        last_seen_ms: Some(2),
        last: None,
        set: None,
        told: Some(Told {
            check: None,
            subject: subject.into(),
            cost: Some(cost),
            cause: "No boundary has the folder. So no check reads it.".into(),
            next: format!("fastgate explain {code}"),
        }),
        ignored: None,
    }
}

fn ignored(mut entry: Tracked) -> Tracked {
    entry.status = "ignored".into();
    entry.ignored = Some(Ignored {
        reason: "generated code".into(),
        by: Some("Robin".into()),
        on: "2026-12-19".into(),
        cost: None,
    });
    entry
}

/// The story with these entries in its project fastgate.
fn with(entries: impl IntoIterator<Item = Tracked>) -> Status {
    let mut doc = story();
    let mut projects = stored(&mut doc).projects.iter_mut();
    let project = projects.find(|p| p.project == FASTGATE);
    project.expect("the project").tracked.extend(entries);
    doc
}

fn two() -> Status {
    with([
        ignored(warning("aaaa0001", "FG2044", "gen", Cost::Files(7))),
        warning("aaaa0002", "FG2044", "tools", Cost::Files(3)),
    ])
}

#[test]
fn a_warning_is_the_first_row_and_an_ignored_one_stays_behind_the_open_ones() {
    let screen = at(&two(), "");
    let rows = signed(&screen);
    let first = rows.first().expect("rows");
    assert!(first.starts_with("warning "), "{screen}");
    assert!(
        first.contains("tools: No boundary has the folder"),
        "{screen}"
    );
    assert!(first.ends_with("3 files"), "{screen}");
    let last = rows.iter().position(|row| row.starts_with("ignored "));
    let last = last.expect("it stays in the list");
    let open = rows.iter().rposition(|row| row.contains("set the end"));
    assert!(Some(last) > open, "{screen}");
    let text = said(&screen);
    assert!(
        text.contains("Status not started. x sets it Its ID aaaa0002"),
        "{text}"
    );
    assert!(text.contains("Evidence So no check reads it."), "{text}");
}

#[test]
fn the_details_of_an_ignored_one_say_who_when_and_why() {
    let screen = marked(&two(), "fastgate", "gen: No boundary").screen(ROOMY.0, ROOMY.1);
    let says = "Reason generated code Ignored by Robin Ignored on 2026-12-19";
    assert!(said(&screen).contains(says), "{screen}");
}

#[test]
fn one_that_costs_twice_as_much_as_then_is_open_and_says_so() {
    let mut entry = ignored(warning("aaaa0003", "FG2044", "gen", Cost::Files(8)));
    entry.status = "not-started".into();
    entry.ignored.as_mut().expect("ignored").cost = Some(Cost::Files(3));
    let screen = at(&with([entry]), "");
    assert!(signed(&screen)[0].starts_with("warning "), "{screen}");
    let says = "Open again ignored at 3 files, now 8 files";
    assert!(said(&screen).contains(says), "{screen}");
}

#[test]
fn the_list_shows_the_warnings_alone_then_what_is_ignored_then_all() {
    let doc = two();
    let all = signed(&at(&doc, "")).len();
    let mut stage = on(&doc, "");
    let mut listed = || {
        stage.press("W");
        let screen = stage.screen(ROOMY.0, ROOMY.1);
        (signed(&screen), screen)
    };
    let (warnings, screen) = listed();
    assert_eq!(warnings.len(), 1, "{screen}");
    assert!(warnings[0].starts_with("warning "), "{screen}");
    let (ignored, screen) = listed();
    assert_eq!(ignored.len(), 1, "{screen}");
    assert!(ignored[0].starts_with("ignored "), "{screen}");
    assert_eq!(listed().0.len(), all);
    let none = at(&story(), "W");
    assert!(none.contains("No open warning here"), "{none}");
}

fn marks(stage: &Stage) -> Vec<(&str, Option<&str>)> {
    let marks = stage.did.iter().filter_map(|effect| match effect {
        Effect::Work(Work::Mark { status, reason, .. }) => {
            Some((status.as_str(), reason.as_deref()))
        }
        _ => None,
    });
    marks.collect()
}

#[test]
fn a_line_asks_why_before_one_is_ignored() {
    let mut stage = on(&two(), "");
    stage.press("x x");
    stage.did.clear();
    stage.press("x enter");
    assert!(marks(&stage).is_empty(), "no reason yet: {:?}", stage.did);
    stage.press("esc");
    assert!(marks(&stage).is_empty(), "Esc leaves it: {:?}", stage.did);
    // `q` and `x` are text here.
    stage.press("x qx");
    for (width, height) in [(80, 24), (120, 40), ROOMY] {
        let screen = stage.screen(width, height);
        assert!(screen.contains("why ignore it: qx"), "{screen}");
    }
    stage.press("enter");
    assert_eq!(marks(&stage), [("ignored", Some("qx"))]);
    stage.did.clear();
    stage.press("W W x");
    assert_eq!(marks(&stage), [("not-started", None)], "the way back");
}

#[test]
fn what_makes_a_result_doubtful_is_never_ignored() {
    let doubtful = warning("aaaa0004", "FG6020", "api", Cost::Files(1));
    let mut stage = on(&with([doubtful]), "");
    stage.press("x x x");
    let set = ["in-progress", "fixed", "not-started"].map(|status| (status, None));
    assert_eq!(marks(&stage), set);
}

#[test]
fn one_that_the_last_run_did_not_give_is_only_counted() {
    let mut old = warning("aaaa0005", "FG2044", "old", Cost::Files(1));
    old.missing = 1;
    let doc = with([old]);
    let screen = at(&doc, "end");
    assert!(
        !rows(&screen).iter().any(|row| row.contains("old:")),
        "{screen}"
    );
    let why = "1 that the last run did not give any more";
    assert!(said(&screen).contains(why), "{screen}");
    let screen = at(&doc, "l");
    assert!(
        rows(&screen).iter().any(|row| row.contains("old: No")),
        "{screen}"
    );
}

/// A word that is too wide would stand on the edge of its box.
#[test]
fn the_tags_keep_every_edge_of_the_list_in_its_place() {
    for (width, height) in [(80, 24), (100, 30), (120, 40), (190, 60)] {
        let mut stage = Stage::new(two());
        stage.styled(width, height);
        stage.press("8 >fastgate");
        let screen = stage.screen(width, height);
        let edges = |line: &str| -> Vec<usize> {
            let cells = line.chars().enumerate();
            cells.filter(|(_, c)| *c == '│').map(|(at, _)| at).collect()
        };
        let mut lines = screen
            .lines()
            .skip_while(|line| !line.contains(" SUGGESTION"));
        let head = edges(lines.next().expect("the heads"));
        let row = lines.next().expect("the first row");
        assert!(row.contains("warning"), "{width}x{height}\n{screen}");
        assert_eq!(edges(row), head, "{width}x{height}\n{screen}");
    }
}
