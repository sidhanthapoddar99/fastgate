//! When each rule speaks, and its sums.

use super::{STUDIO, all_stored, at, commands, config, reusing, rows, set};
use crate::model::speed::{Change, speed_rows};
use crate::model::totals::Range;
use crate::testing::story;
use fastgate_status::{Part, Status};

const REUSE: &str = "Reuse a pass";

fn reuses(doc: &Status) -> bool {
    at(doc, "6", (120, 40)).contains(REUSE)
}

#[test]
fn the_sums_are_those_of_the_week() {
    let screen = at(&reusing(), "6", (120, 40));
    let rows = rows(&screen);
    assert!(
        rows[0].contains(REUSE) && rows[0].contains("~8m 36s"),
        "{screen}"
    );
    assert!(rows[0].contains("~18 GB"), "{screen}");
    assert!(rows[0].ends_with("fair"), "{screen}");
    assert!(rows[1].contains("41s slower") && rows[1].contains("~5m 16s"));
    assert!(rows[2].contains("25s slower") && rows[2].contains("~2m 16s"));
    assert!(rows[3].contains("31 GB once"));
    assert!(rows[4].contains("Split") && !rows[4].contains('~'));
    assert!(screen.contains("25m 24s a day in this target, up to ~8m 36s less"));
    let says = at(&reusing(), "6 ?", (120, 40));
    let says = says.split_whitespace().collect::<Vec<_>>().join(" ");
    let sum = "38% of 54 full runs is 21. At 2m 52s and 5.9 GB each, that is 8m 36s and";
    assert!(says.contains(sum), "{says}");
    // The line comes first, because without it the command says nothing.
    let add = screen.find("cache-inputs = \"declared\"  under [target.fastgate]");
    let try_ = screen.find("fastgate run --cache-shadow --json fastgate");
    assert!(add.is_some() && add < try_, "{screen}");
}

#[test]
fn a_target_that_already_reuses_is_left_alone() {
    // In the story it did so 44 times this week.
    assert!(!reuses(&story()));
    assert!(reuses(&reusing()));
}

#[test]
fn a_setting_that_blocks_reuse_or_turns_it_on_ends_the_suggestion() {
    for (key, value) in [
        ("target.fastgate.cache-inputs", "declared"),
        ("target.fastgate.cache-inputs[0]", "data/**"),
        ("target.fastgate.needs[0]", "postgres"),
        ("target.fastgate.case-wrap[0]", "nice"),
        ("external.engine.targets[0]", "fastgate"),
    ] {
        let mut doc = reusing();
        config(&mut doc).rows.push(set(key, value));
        assert!(!reuses(&doc), "{key} = {value}");
    }
    let mut doc = reusing();
    let rows = &mut config(&mut doc).rows;
    rows.push(set("target.fastgate.wrap[0]", "nice"));
    rows.push(set("database.main.image", "postgres:18"));
    assert!(!reuses(&doc), "the wrapper may reach the database");
}

#[test]
fn a_wrapper_a_step_or_a_path_in_the_tests_ends_no_suggestion() {
    let mut doc = reusing();
    let rows = &mut config(&mut doc).rows;
    rows.retain(|row| !row.key.starts_with("database."));
    for (key, value) in [
        ("target.fastgate.wrap[0]", "nice"),
        ("target.fastgate.needs[0]", "assets"),
        ("step.assets.inputs[0]", "web/**"),
        ("target.fastgate.path-independent", "false"),
    ] {
        config(&mut doc).rows.push(set(key, value));
    }
    assert!(reuses(&doc));
}

#[test]
fn only_a_rust_target_is_offered_reuse() {
    let mut doc = reusing();
    let runner = |r: &&mut fastgate_status::ConfigRow| r.key == "target.fastgate.runner";
    let row = config(&mut doc).rows.iter_mut().find(runner);
    row.expect("the runner").value = "go".into();
    assert!(!reuses(&doc));
}

#[test]
fn reuse_is_offered_only_where_the_settings_are_in_view() {
    let mut doc = reusing();
    doc.folder = "/home/dev/projects/studio/.worktrees/slot-2".into();
    assert!(!reuses(&doc));
    assert!(!at(&reusing(), "6 p studio enter", (120, 40)).contains(REUSE));
}

#[test]
fn reuse_needs_enough_runs_and_a_target_that_shows_the_way() {
    let mut few = reusing();
    let days = commands(&mut few).targets.iter_mut();
    days.filter(|d| d.target == "fastgate" && d.age > 0)
        .for_each(|d| d.full_ms.clear());
    assert!(!reuses(&few), "nine full runs");
    let mut alone = reusing();
    commands(&mut alone).targets.retain(|d| d.target != "cli");
    assert!(!reuses(&alone));
}

#[test]
fn speed_and_this_page_name_the_same_slower_targets() {
    let mut doc = story();
    let here: Vec<String> = rows(&at(&doc, "6", (160, 48)))
        .into_iter()
        .filter(|row| row.contains(" slower"))
        .collect();
    let rows = speed_rows(commands(&mut doc), None, Range::Week);
    let slower = rows
        .iter()
        .filter(|r| matches!(r.change, Change::Slower { .. }));
    let slower: Vec<&str> = slower.map(|r| r.target.as_str()).collect();
    assert_eq!(here.len(), slower.len(), "{here:?} {slower:?}");
    for target in slower {
        assert!(here.iter().any(|row| row.contains(&format!("· {target}"))));
    }
}

#[test]
fn a_target_is_not_named_twice_for_one_slowdown() {
    let mut doc = story();
    let count = |doc: &Status| at(doc, "6", (120, 40)).matches("Investigate").count();
    assert_eq!(count(&doc), 0);
    // It is no slower than last week, so the project's own analysis still has its say.
    let days = commands(&mut doc).targets.iter_mut();
    days.filter(|d| d.project == STUDIO && d.target == "api" && d.age > 6)
        .for_each(|d| d.full_ms.clear());
    assert_eq!(count(&doc), 1);
}

#[test]
fn a_long_test_without_its_two_times_has_no_saving() {
    let mut doc = story();
    all_stored(&mut doc).for_each(|found| found.evidence.clear());
    let screen = at(&doc, "6", (120, 40));
    let split = rows(&screen).into_iter().find(|r| r.contains("Split"));
    let split = split.expect("the row");
    assert!(
        split.starts_with('4') && split.matches('—').count() == 2,
        "{split}"
    );
}

#[test]
fn a_folder_that_is_small_or_in_use_is_not_offered() {
    let unused = |doc: &Status| at(doc, "6", (120, 40)).contains("Delete builds unused");
    assert!(unused(&story()));
    let mut small = story();
    if let Part::Read(analytics) = &mut small.analytics
        && let Part::Read(builds) = &mut analytics.builds
    {
        builds
            .worktrees
            .iter_mut()
            .for_each(|w| w.bytes = Some(900_000_000));
    }
    assert!(!unused(&small));
    let mut doc = story();
    let mut run = commands(&mut doc).runs[0].clone();
    run.project = STUDIO.into();
    run.worktree = "/home/dev/projects/studio/.worktrees/slot-4".into();
    commands(&mut doc).runs.push(run);
    assert!(!unused(&doc));
}

#[test]
fn the_longest_test_of_one_program_promises_no_saving() {
    // Two programs of one test each take as long, and they run side by side.
    let mut doc = story();
    for found in all_stored(&mut doc) {
        if found.code == "FG6910" {
            found.subject = Some("pole::x long_x".into());
            found.evidence.insert("median_ms".into(), 6_000);
            found.evidence.insert("peer_floor_ms".into(), 0);
        }
    }
    let screen = at(&doc, "6 end", (120, 40));
    let rows = rows(&screen);
    let last = rows.last().expect("a row");
    assert!(last.contains("Split the longest test of program"), "{last}");
    assert_eq!(last.matches('—').count(), 2, "{last}");
    assert!(screen.contains("Split the longest test of program pole::x"));
    assert!(!screen.contains("a day in this target"), "{screen}");
    assert!(!screen.contains("All the others"), "{screen}");
}

#[test]
fn a_saving_is_time_of_the_target_and_not_of_the_run() {
    let screen = at(&story(), "6", (120, 40));
    let line = screen.lines().find(|l| l.contains("   Time  "));
    let line = line.expect("the time of the target");
    assert!(line.contains("up to ~5m 16s less"), "{screen}");
    assert!(!screen.contains("run time"), "{screen}");
    let says = at(&story(), "6 ?", (120, 40));
    let says = says.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        says.contains("A run of several targets gets shorter by less."),
        "{says}"
    );
}
