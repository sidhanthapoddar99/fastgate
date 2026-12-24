//! What stands in the list, in what order, and where a row leads.

use super::{HARBOR, ROOMY, commands, marked, on, rows, said};
use crate::analysis::{Answer, Ask, Improved};
use crate::fmt;
use crate::pages::Page;
use crate::testing::{Stage, analyses, story};
use fastgate_status::{Part, Status};

/// What `fastgate improve` and `fastgate analyze` say of the same runs.
fn told() -> Box<Improved> {
    let ask = Ask::Improve { project: None };
    match analyses::Runs::default().answer(&ask) {
        Ok(Answer::Improved(improved)) => improved,
        _ => panic!("the example answers"),
    }
}

#[test]
fn every_time_is_that_of_the_answer_and_the_most_time_is_first() {
    let screen = on(&story(), "").screen(ROOMY.0, ROOMY.1);
    let rows = rows(&screen);
    let told = told();
    let first = &told.worth.first[0].0;
    assert!(rows[0].starts_with(&first.message[..30]), "{screen}");
    assert!(told.worth.first.len() > 5, "a list worth sorting");
    for (finding, _) in &told.worth.first {
        let says = |row: &&String| {
            let time = row.ends_with(&fmt::took(finding.time_ms));
            time && row.starts_with(&finding.message[..20])
        };
        assert!(rows.iter().any(|row| says(&row)), "{finding:?}\n{screen}");
    }
    let mut times: Vec<u64> = (told.worth.first.iter())
        .map(|(finding, _)| finding.time_ms)
        .chain(told.wins.values().filter_map(|wins| wins.ok()))
        .collect();
    times.sort_unstable_by(|a, b| b.cmp(a));
    let shown = rows.iter().take(times.len());
    for (row, time) in shown.zip(times) {
        assert!(row.ends_with(&fmt::took(time)), "{row}\n{screen}");
    }
}

#[test]
fn the_same_project_filter_goes_to_the_program_and_to_the_stored_ones() {
    let stage = on(&story(), "p harbor enter");
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    let rows = rows(&screen);
    assert!(rows.iter().any(|row| row.starts_with("api set the end")));
    assert!(rows.iter().any(|row| row.contains("slowdown in api")));
    let other = ["fastgate", "rust", "queue"];
    let other = |row: &String| other.iter().any(|name| row.contains(name));
    assert!(!rows.iter().any(other), "{screen}");
}

#[test]
fn enter_opens_the_target_on_speed_and_copies_the_path_of_a_folder() {
    let mut stage = marked(&story(), "api set the end");
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Speed);
    let mut stage = marked(&story(), "Delete the builds");
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Improve);
    let did = format!("{:?}", stage.did);
    assert!(did.contains("/home/dev/projects/harbor/.worktrees/slot-4"));
    assert!(
        !did.contains("rm "),
        "a path, not a command that deletes it"
    );
}

#[test]
fn a_command_is_copied_with_the_folder_it_must_run_in() {
    let copied = |what: &str| {
        let mut stage = marked(&story(), what);
        stage.press("c");
        format!("{:?}", stage.did)
    };
    let harbor = copied("slowdown in api");
    assert!(harbor.contains("cd /home/dev/projects/harbor/"), "{harbor}");
    let command = "&& fastgate times --slowest 20 -- api";
    assert!(harbor.contains(command), "{harbor}");
    // The folder in view is already fastgate's.
    let here = copied("Split queue");
    assert!(!here.contains("cd /home"), "{here}");
}

#[test]
fn the_danger_of_a_deletion_stands_with_it() {
    let screen = marked(&story(), "Delete the builds").screen(ROOMY.0, ROOMY.1);
    let says = "Careful Delete only the folders named target in it, not the worktree.";
    assert!(said(&screen).contains(says), "{screen}");
}

#[test]
fn a_folder_that_is_small_or_in_use_is_not_offered() {
    let unused = |doc: &Status| super::at(doc, "").contains("Delete the builds");
    assert!(unused(&story()));
    let mut small = story();
    if let Part::Read(analytics) = &mut small.analytics
        && let Part::Read(builds) = &mut analytics.builds
    {
        let folders = builds.worktrees.iter_mut();
        folders.for_each(|folder| folder.bytes = Some(900_000_000));
    }
    assert!(!unused(&small));
    let mut doc = story();
    let mut run = commands(&mut doc).runs[0].clone();
    run.project = HARBOR.into();
    run.worktree = "/home/dev/projects/harbor/.worktrees/slot-4".into();
    commands(&mut doc).runs.push(run);
    assert!(!unused(&doc));
}

#[test]
fn a_change_that_wins_nothing_says_so_and_stands_after_all_that_win_something() {
    // `web` ends before `api` in every run.
    const KEY: &str = "FG6911:test:web:";
    let mut doc = story();
    for of in &mut super::stored(&mut doc).projects {
        let mut first = of.tracked[0].clone();
        if of.project == HARBOR {
            first.key = KEY.into();
            first.status = "not-started".into();
            of.tracked.push(first);
        }
    }
    let mut stage = Stage::new(doc);
    stage.analyses.follows = Some(KEY);
    stage.styled(ROOMY.0, ROOMY.1);
    stage.press("7 end");
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    let rows = rows(&screen);
    let last = rows.last().expect("rows");
    assert!(
        last.starts_with(KEY) && last.ends_with("nothing"),
        "{screen}"
    );
    let says = "Time nothing: no run of the last 7 days waited for its target alone";
    assert!(said(&screen).contains(says), "{screen}");
}
