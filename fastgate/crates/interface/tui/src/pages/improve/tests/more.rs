//! Keys, gaps, and what is never said.

use super::{STUDIO, at, reusing, rows, stored};
use crate::pages::Page;
use crate::testing::{Stage, story};
use fastgate_status::Part;

#[test]
fn a_rank_stays_with_its_row_under_a_sort_and_a_find() {
    let screen = at(&story(), "6 / api enter", (120, 40));
    assert!(rows(&screen)[0].starts_with("2  "), "{screen}");
    let screen = at(&story(), "6 s s s", (120, 40));
    assert!(rows(&screen)[0].starts_with("3  "), "{screen}");
}

#[test]
fn enter_opens_the_target_on_speed_and_nothing_for_a_folder() {
    let mut s = Stage::new(story());
    s.press("6 down enter");
    assert_eq!(s.app().page, Page::Speed);
    let mut s = Stage::new(story());
    s.press("6 down down enter");
    assert_eq!(s.app().page, Page::Improve);
}

fn copied(keys: &str) -> String {
    let mut s = Stage::new(story());
    s.press(keys);
    format!("{:?}", s.did)
}

#[test]
fn a_command_is_copied_with_the_folder_it_must_run_in() {
    let studio = copied("6 down c");
    assert!(studio.contains("cd /home/dev/projects/studio/"), "{studio}");
    assert!(
        studio.contains("&& fastgate times --slowest 20 -- api"),
        "{studio}"
    );
    // The folder in view is already fastgate's.
    let here = copied("6 c");
    assert!(!here.contains("cd /home"), "{here}");
    let mut s = Stage::new(reusing());
    s.press("6 c");
    let screen = s.screen(120, 40);
    assert!(
        screen.contains("First add cache-inputs = \"declared\" under [target.fastgate]"),
        "{screen}"
    );
    let folder = copied("6 down down c");
    assert!(folder.contains("/home/dev/projects/studio/.worktrees/slot-4"));
    assert!(
        !folder.contains("rm "),
        "a path, not a command that deletes it"
    );
}

#[test]
fn the_danger_stands_at_every_size() {
    for size in [(80, 24), (100, 30), (120, 40)] {
        let screen = at(&reusing(), "6", size);
        assert!(screen.contains("! Careful"), "{size:?}\n{screen}");
        let folder = at(&story(), "6 down down", size);
        assert!(folder.contains("not the worktree"), "{size:?}\n{folder}");
    }
}

#[test]
fn projects_that_were_not_analysed_are_named() {
    let mut doc = story();
    stored(&mut doc).projects.retain(|p| p.project != STUDIO);
    let says = at(&doc, "6 ?", (120, 40));
    assert!(says.contains("Not analysed"), "{says}");
    assert!(says.contains("studio"), "{says}");
}

#[test]
fn without_stored_suggestions_the_others_still_stand() {
    let mut doc = story();
    doc.insights = Some(Part::Unknown {
        why: "the store is locked".into(),
    });
    let screen = at(&doc, "6", (120, 40));
    assert!(screen.contains("41s slower"), "{screen}");
    assert!(screen.contains("the stored ones unread"), "{screen}");
    assert!(screen.lines().nth(5).unwrap().contains("3+"), "{screen}");
    let says = at(&doc, "6 ?", (120, 40));
    assert!(says.contains("the store is locked"), "{says}");
}
