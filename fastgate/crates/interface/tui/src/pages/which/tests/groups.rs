//! The facts of a run stand in groups, the same on every page: what it took, what only some runs
//! have, and what names the run and where it ran. In a wide box two short ones share a row.

use crate::pages::opened::tests::stopped;
use crate::pages::{Page, Room};
use crate::testing::{Stage, quiet, story};
use fastgate_status::{Part, Status};
use std::collections::BTreeSet;

const TOOK: [&str; 2] = ["Time", "Reused"];
/// `Project` stands only where the title does not name it.
const NAMES: [&str; 8] = [
    "Started",
    "Ran on",
    "Run ID",
    "Fastgate",
    "Project ID",
    "System",
    "Project",
    "Folder",
];
/// What stays the longest in a box with few rows comes first.
const STAYS: [&str; 10] = [
    "Run ID",
    "Time",
    "Reused",
    "Project",
    "Folder",
    "Started",
    "Fastgate",
    "Ran on",
    "System",
    "Project ID",
];

/// A line that goes on with the value of the one above it.
const MORE: &str = "+";

/// The story with a run that changed files, and two that were stopped.
fn doc() -> Status {
    let mut doc = story();
    let Part::Read(commands) = &mut doc.commands else {
        panic!("the story has its commands");
    };
    let mut passed = commands.runs.iter_mut().filter(|r| r.result == "passed");
    passed.next().expect("a run").edited = Some("3 files".into());
    let mut failed = commands.runs.iter_mut().filter(|r| r.result == "failed");
    stopped::older(failed.next().expect("a run"));
    stopped::newer(failed.next().expect("a run"));
    doc
}

/// What the column of the names says in each line of the facts, for each row of a page whose
/// details show where a run ran. `true` for a run that ended.
fn facts(doc: &Status, keys: &str, (width, rows): (u16, u16)) -> Vec<(bool, Vec<String>)> {
    let mut stage = Stage::new(doc.clone());
    stage.styled(190, 60);
    stage.press(keys);
    let app = stage.app();
    let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
    let shown = shown.expect("a page");
    let of = |at: usize, rows: u16| -> Vec<String> {
        let room = Room { width, rows };
        let lines = shown.model.detail(&cx, at, room).lines;
        let facts = lines
            .iter()
            .take_while(|l| !crate::widgets::details::is_name(l));
        let facts = facts.map(|l| crate::widgets::plain(&l.spans));
        let facts = facts.take_while(|l| !l.starts_with("fastgate "));
        let name = |l: String| {
            let name = l.chars().take(13).collect::<String>().trim().to_owned();
            // The second line of a value has no name, and is not empty.
            match name.is_empty() && !l.trim().is_empty() {
                true => MORE.to_owned(),
                false => name,
            }
        };
        facts.map(name).collect()
    };
    let all = 0..shown.fixed.items.len();
    let runs = all.filter(|at| of(*at, Room::ALL).contains(&"Ran on".to_owned()));
    let ended = |at: &usize| shown.model.run_id(&cx, *at).is_some();
    runs.map(|at| (ended(&at), of(at, rows))).collect()
}

/// Every line of the details of each row of a page.
fn whole(doc: &Status, keys: &str, (width, rows): (u16, u16)) -> Vec<Vec<String>> {
    let mut stage = Stage::new(doc.clone());
    stage.styled(190, 60);
    stage.press(keys);
    let app = stage.app();
    let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
    let shown = shown.expect("a page");
    let room = Room { width, rows };
    let of = |at| shown.model.detail(&cx, at, room).lines;
    let text = |l: &ratatui::text::Line<'_>| crate::widgets::plain(&l.spans);
    let all = (0..shown.fixed.items.len()).map(of);
    all.map(|lines| lines.iter().map(text).collect()).collect()
}

fn is_common(name: &str) -> bool {
    STAYS.contains(&name)
}

/// The names in each group of the facts of a run, told apart by the empty lines alone.
fn groups(lines: &[String]) -> Vec<Vec<&str>> {
    let named = |group: &[String]| -> Vec<usize> {
        let at = 0..group.len();
        at.filter(|at| group[*at] != MORE).collect()
    };
    let groups = lines.split(String::is_empty);
    let groups = groups.map(|g| named(g).into_iter().map(|at| g[at].as_str()).collect());
    groups.collect()
}

/// Checks the groups of one run and gives back the names of what only some runs have.
fn checked(page: Page, ended: bool, lines: &[String]) -> Vec<&str> {
    let mut groups = groups(lines);
    // One empty line before the next part.
    let next = groups.pop_if(|group| group.is_empty());
    assert!(next.is_some() || !ended, "{lines:#?}");
    if ended {
        let took = groups.remove(0);
        assert!(took == TOOK || took == TOOK[..1], "{lines:#?}");
    }
    let is_said = |name: &&str| match *name {
        "Run ID" => ended,
        "Project" => page != Page::Runs,
        _ => true,
    };
    let names: Vec<&str> = NAMES.into_iter().filter(is_said).collect();
    assert_eq!(groups.pop(), Some(names), "{lines:#?}");
    let others = groups.concat();
    assert!(others.iter().all(|n| !is_common(n)), "{lines:#?}");
    others
}

#[test]
fn the_facts_of_every_run_stand_in_the_same_groups_one_empty_line_apart() {
    let mut others = BTreeSet::new();
    for (keys, page) in [("1", Page::Now), ("3 >harbor", Page::Runs)] {
        for width in [41, 70, 79] {
            let runs = facts(&doc(), keys, (width, Room::ALL));
            // Only a run that recorded no target with tests does not say how many it reused.
            let ended = runs.iter().filter(|(ended, _)| *ended);
            let says = ended.filter(|(_, l)| l.contains(&"Reused".to_owned()));
            assert!(says.count() > 5, "{page:?} {width}");
            for (ended, lines) in &runs {
                others.extend(checked(page, *ended, lines).into_iter().map(str::to_owned));
            }
        }
    }
    for name in ["Changed", "Wrote", "Threads", "Held back by", "Memory"] {
        assert!(others.contains(name), "{name} is not in {others:?}");
    }
}

/// A run without such facts has no empty group, so never two empty lines in a row.
#[test]
fn a_fact_that_a_run_does_not_have_leaves_no_gap() {
    for keys in ["1", "3 >harbor"] {
        for width in [41, 70, 130] {
            for lines in whole(&doc(), keys, (width, Room::ALL)) {
                let two = lines.windows(2).any(|two| two.iter().all(String::is_empty));
                assert!(!two && !lines[0].is_empty(), "{keys} {width}: {lines:#?}");
            }
        }
    }
    let mut own = doc();
    let Part::Read(commands) = &mut own.commands else {
        panic!("the story has its commands");
    };
    // A name that a person chose is the project's ID already.
    commands
        .runs
        .iter_mut()
        .for_each(|r| r.project = "plain".into());
    for (_, lines) in facts(&quiet(own), "3 >harbor", (70, Room::ALL)) {
        assert!(!lines.contains(&"Project ID".to_owned()), "{lines:#?}");
    }
}

#[test]
fn in_a_low_box_the_empty_lines_go_first_and_then_the_facts_that_stay_the_shortest() {
    for keys in ["1", "3 >harbor"] {
        let roomy = facts(&doc(), keys, (70, 60));
        for rows in 3..=30 {
            let low = facts(&doc(), keys, (70, rows));
            for ((ended, all), (_, lines)) in roomy.iter().zip(low).filter(|((e, _), _)| *e) {
                assert!(ended);
                let has = |lines: &[String]| -> Vec<&'static str> {
                    let is_in = |n: &&str| lines.iter().any(|l| l == n);
                    STAYS.into_iter().filter(is_in).collect()
                };
                let (all, left) = (has(all), has(&lines));
                assert_eq!(left[0], "Run ID", "{keys} {rows}: {lines:#?}");
                assert_eq!(left, all[..left.len()], "{keys} {rows}: {lines:#?}");
                let order = TOOK.iter().chain(&NAMES);
                let order: Vec<&str> = order.copied().filter(|n| left.contains(n)).collect();
                let shown = lines.iter().map(String::as_str);
                let shown: Vec<&str> = shown.filter(|n| is_common(n)).collect();
                assert_eq!(shown, order, "{keys} {rows}: {lines:#?}");
                if left.len() < all.len() {
                    let last = lines.iter().rposition(|l| is_common(l)).expect("one");
                    let gap = lines[..last].iter().any(String::is_empty);
                    assert!(!gap, "{keys} {rows}: {lines:#?}");
                }
            }
        }
    }
}

#[test]
fn from_80_cells_on_two_short_facts_share_a_row_and_no_word_is_cut() {
    let pairs = [
        ("Started", "Ran on"),
        ("Run ID", "Fastgate"),
        ("Project ID", "System"),
    ];
    for width in 80..=140 {
        // Only a run that ended has all six.
        let ended = quiet(doc());
        let rows = whole(&ended, "3 >harbor", (width, Room::ALL));
        let narrow = whole(&ended, "3 >harbor", (79, Room::ALL));
        for (rows, narrow) in rows.iter().zip(&narrow) {
            assert!(rows.iter().all(|l| crate::fmt::cells(l) <= width.into()));
            for (left, right) in pairs {
                let row = rows.iter().find(|l| l.starts_with(left)).expect("the fact");
                let of = |name: &str| {
                    let alone = narrow.iter().find(|l| l.starts_with(name));
                    alone.expect("the fact alone").trim_end().to_owned()
                };
                let shared = row.contains(&of(left)) && row.contains(&of(right));
                assert!(shared, "{width}: {row}");
            }
            // The title names the project.
            assert!(!rows.iter().any(|l| l.starts_with("Project  ")));
        }
    }
}
