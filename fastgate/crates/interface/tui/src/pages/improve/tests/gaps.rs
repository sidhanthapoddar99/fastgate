//! What the page shows before the runs are read, and what it says when something cannot be read.

use super::{ROOMY, at, rows, said, stored};
use crate::testing::{Stage, story};
use fastgate_status::{Part, Status};

fn slow(doc: &Status, project: &str) -> Stage {
    let mut stage = Stage::new(doc.clone());
    stage.slow_analysis = true;
    stage.styled(ROOMY.0, ROOMY.1);
    stage.within("8", project, "");
    stage
}

#[test]
fn it_opens_at_once_with_what_is_known_and_says_what_is_being_read() {
    let screen = slow(&story(), "harbor").screen(ROOMY.0, ROOMY.1);
    let kept = rows(&screen);
    let folder = kept.iter().find(|row| row.contains("delete its builds"));
    assert!(folder.expect("a folder").ends_with("31 GB"), "{screen}");
    let mut stage = slow(&story(), "fastgate");
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    let now = rows(&screen);
    let split = now
        .iter()
        .find(|row| row.starts_with("fastgate: split the case that it waits for"));
    let split = split.expect("the stored ones stand already");
    assert!(split.ends_with("reading…"), "{screen}");
    assert!(screen.contains("more are being read"), "{screen}");
    assert!(!screen.contains("set the end"), "{screen}");
    stage.answer_analysis();
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    assert!(rows(&screen)[0].contains("set the end"), "{screen}");
    assert!(!screen.contains("reading"), "{screen}");
}

#[test]
fn a_jump_waits_for_the_row_that_is_still_being_read() {
    let mut stage = Stage::new(story());
    stage.styled(ROOMY.0, ROOMY.1);
    stage.press("8 esc up enter >*");
    while !stage.screen(ROOMY.0, ROOMY.1).contains("│▌memory: ") {
        stage.press("down");
    }
    stage.slow_analysis = true;
    stage.press("enter");
    assert!(!stage.screen(ROOMY.0, ROOMY.1).contains("memory: "));
    stage.answer_analysis();
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    assert!(
        screen.contains("▌   memory: ") || screen.contains("▌memory: "),
        "{screen}"
    );
}

#[test]
fn a_store_that_cannot_be_read_says_why_and_the_stored_ones_still_stand() {
    let mut stage = Stage::new(story());
    stage.analyses.broken = Some("the store is locked");
    stage.press("8 >fastgate");
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    let rows = rows(&screen);
    let split = rows
        .iter()
        .find(|row| row.starts_with("fastgate: split the case that it waits for"));
    assert!(
        split.expect("a stored one").ends_with("not read"),
        "{screen}"
    );
    assert!(!screen.contains("0 with"), "{screen}");
    assert!(
        !screen.contains("reading"),
        "nobody reads any more: {screen}"
    );
    assert!(screen.contains("the runs could not be read"), "{screen}");
    stage.press("?");
    let help = stage.screen(ROOMY.0, ROOMY.1);
    assert!(help.contains("the store is locked"), "{help}");
}

#[test]
fn an_empty_page_says_what_was_looked_for_or_could_not_be_read() {
    let mut doc = story();
    stored(&mut doc).projects.clear();
    if let Part::Read(analytics) = &mut doc.analytics
        && let Part::Read(builds) = &mut analytics.builds
    {
        builds.worktrees.truncate(2);
    }
    let empty = |doc: &Status| {
        let mut stage = Stage::new(doc.clone());
        stage.analyses.none = true;
        stage.press("8 >fastgate");
        said(&stage.screen(80, 24))
    };
    assert!(empty(&doc).contains("Nothing ran in the last 7 days."));
    let why = "the disk is gone";
    doc.insights = Part::Unknown { why: why.into() };
    let screen = empty(&doc);
    let says = "so far. Not read: the stored suggestions (the disk is gone).";
    assert!(screen.contains(says), "{screen}");
}

#[test]
fn a_time_that_nobody_knows_reads_unknown_and_never_zero() {
    let mut doc = story();
    // Its key names one case, and the kept runs know targets.
    let tracked = &mut stored(&mut doc).projects[0].tracked;
    tracked[2].key = "FG6915:test:fastgate:queue one".into();
    let screen = at(&doc, "l");
    let row = rows(&screen)
        .into_iter()
        .find(|row| row.contains("queue one"));
    assert!(row.expect("the row").ends_with("unknown"), "{screen}");
}
