//! Where the page names the line that keeps a target from reusing its passes.

use super::{FASTGATE, config, marked, on};
use crate::testing::story;
use fastgate_status::{Part, Status};

/// Whether the detail of the target that never reuses a pass names the line.
fn offered(doc: &Status) -> bool {
    let screen = marked(doc, "runs though already green").screen(240, 60);
    assert!(screen.contains("│ Evidence"), "{screen}");
    screen.contains("reuse: false")
}

#[test]
fn a_target_that_never_reuses_gets_the_line_its_place_and_its_danger() {
    let screen = marked(&story(), "runs though already green").screen(240, 60);
    let screen = super::said(&screen);
    for says in [
        "Set so reuse: false in .fastgate/boundaries/fastgate.yaml:7",
        "One way Delete that line.",
        "fastgate does not see it",
        "Try it with fastgate run --cache-shadow --json fastgate",
    ] {
        assert!(screen.contains(says), "{says}\n{screen}");
    }
}

#[test]
fn only_a_target_in_view_that_its_settings_run_every_time_gets_it() {
    assert!(offered(&story()));
    let mut reused = story();
    let rows = &mut config(&mut reused).rows;
    let row = rows.iter_mut().find(|row| row.key == "fastgate.reuse");
    row.expect("the story has it").value = "true".into();
    assert!(!offered(&reused));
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
