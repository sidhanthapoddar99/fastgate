//! Where the page names the setting that lets a target reuse its passes.

use super::{FASTGATE, config, marked, on, set};
use crate::testing::story;
use fastgate_status::{Part, Status};

/// Whether the detail of the target that never reuses a pass names the setting.
fn offered(doc: &Status) -> bool {
    let screen = marked(doc, "runs though already green").screen(240, 60);
    assert!(screen.contains("│ Evidence"), "{screen}");
    screen.contains("cache-inputs = \"declared\"")
}

#[test]
fn a_target_that_never_reuses_gets_the_setting_its_place_and_its_danger() {
    let screen = marked(&story(), "runs though already green").screen(240, 60);
    let screen = super::said(&screen);
    for says in [
        "One way cache-inputs = \"declared\"",
        "Goes under [target.fastgate] in ",
        "the old pass still counts",
        "Try it with fastgate run --cache-shadow --json fastgate",
    ] {
        assert!(screen.contains(says), "{says}\n{screen}");
    }
}

#[test]
fn a_setting_that_blocks_reuse_or_turns_it_on_already_ends_the_advice() {
    for (key, value) in [
        ("target.fastgate.cache-inputs", "declared"),
        ("target.fastgate.cache-inputs[0]", "data/**"),
        ("target.fastgate.needs[0]", "postgres"),
        ("target.fastgate.case-wrap[0]", "nice"),
        ("external.engine.targets[0]", "fastgate"),
    ] {
        let mut doc = story();
        config(&mut doc).rows.push(set(key, value));
        assert!(!offered(&doc), "{key} = {value}");
    }
    let mut doc = story();
    let rows = &mut config(&mut doc).rows;
    rows.push(set("target.fastgate.wrap[0]", "nice"));
    rows.push(set("database.main.image", "postgres:18"));
    assert!(!offered(&doc), "the wrapper may reach the database");
}

#[test]
fn a_wrapper_a_step_or_a_path_in_the_tests_ends_no_advice() {
    let mut doc = story();
    let rows = &mut config(&mut doc).rows;
    rows.retain(|row| !row.key.starts_with("database."));
    for (key, value) in [
        ("target.fastgate.wrap[0]", "nice"),
        ("target.fastgate.needs[0]", "assets"),
        ("step.assets.inputs[0]", "web/**"),
        ("target.fastgate.path-independent", "false"),
    ] {
        rows.push(set(key, value));
    }
    assert!(offered(&doc));
}

#[test]
fn only_a_rust_target_whose_settings_are_in_view_gets_it() {
    let mut doc = story();
    let runner = |row: &&mut fastgate_status::ConfigRow| row.key == "target.fastgate.runner";
    let row = config(&mut doc).rows.iter_mut().find(runner);
    row.expect("the runner").value = "go".into();
    assert!(!offered(&doc));
    let mut elsewhere = story();
    elsewhere.folder = "/home/dev/projects/harbor/.worktrees/slot-2".into();
    assert!(!offered(&elsewhere));
    let mut unread = story();
    unread.config = Part::Unknown {
        why: "it does not load".into(),
    };
    assert!(!offered(&unread));
    // The row itself stands in every one of them.
    let mut stage = on(&unread, "p fastgate enter");
    let shown = stage.app().scope.project.clone();
    assert_eq!(shown.as_deref(), Some(FASTGATE));
    assert!(stage.screen(240, 48).contains("though already green"));
}
