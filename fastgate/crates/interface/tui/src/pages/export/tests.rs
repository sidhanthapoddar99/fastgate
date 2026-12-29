//! The page as a person meets it: what the zip holds, Enter to write it, how far it got and
//! where it went.

use crate::app::Effect;
use crate::export::{ExportMove, Progress};
use crate::testing::{Stage, story};

/// Export, opened from the menu: three past Global.
fn opened() -> Stage {
    let mut stage = Stage::new(story());
    stage.press("@Global esc down down down enter");
    stage
}

fn exports(stage: &Stage) -> usize {
    stage
        .did
        .iter()
        .filter(|e| matches!(e, Effect::Export))
        .count()
}

#[test]
fn the_page_lists_what_the_zip_holds_before_anything_is_written() {
    let stage = opened();
    let screen = stage.screen(120, 40);
    for said in [
        "Export",
        "What do I send when fastgate goes wrong?",
        "What the zip holds",
        "settings",
        "analytics",
        "run-logs",
        "manifest.json",
        "not written",
        "Review this zip",
        "logs can hold secrets",
    ] {
        assert!(screen.contains(said), "{said}\n{screen}");
    }
    // The page claims nothing no rule can promise.
    assert!(!screen.contains("or credentials"), "{screen}");
    assert_eq!(exports(&stage), 0, "opening the page writes nothing");
}

#[test]
fn enter_writes_the_zip_and_the_page_names_it_and_c_copies_its_path() {
    let mut stage = opened();
    stage.press("enter");
    assert_eq!(exports(&stage), 1);
    let screen = stage.screen(120, 40);
    let path = "/home/dev/Downloads/fastgate-export-20261212-143207.zip";
    assert!(screen.contains("Review this zip"), "{screen}");
    assert!(screen.contains("1,204 files"), "{screen}");
    stage.press("c");
    let copied = stage.did.iter().rev().find_map(|e| match e {
        Effect::Copy(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(copied.as_deref(), Some(path));
}

#[test]
fn while_the_zip_is_written_the_page_says_how_far_and_starts_no_second() {
    let mut stage = opened();
    stage.exports = vec![ExportMove::Step(Progress {
        part: "run-logs".into(),
        done: 602,
        of: 1_204,
    })];
    stage.press("enter");
    let screen = stage.screen(120, 40);
    assert!(screen.contains("writing"), "{screen}");
    assert!(screen.contains("602 of 1,204 files"), "{screen}");
    stage.press("enter");
    assert_eq!(exports(&stage), 1, "one export at a time");
    assert!(stage.screen(120, 40).contains("The zip is being written"));
}

#[test]
fn a_failed_export_says_why_and_can_be_tried_again() {
    let mut stage = opened();
    stage.exports = vec![ExportMove::Done(Err("Downloads is full".into()))];
    stage.press("enter");
    let screen = stage.screen(120, 40);
    assert!(
        screen.contains("No zip was written: Downloads is full"),
        "{screen}"
    );
    stage.press("enter");
    assert_eq!(exports(&stage), 2);
}
