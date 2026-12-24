//! A window too short for the picture of the run and its log: one of them has the room, and one
//! key brings the other.

use super::stopped::never;
use super::{opened, rows, says, text};
use crate::testing::{Stage, graphs, with_run};

const SHORT: (u16, u16) = (80, 20);

/// The run of 13 targets with a script that failed. Each target that ran has a log.
fn red(size: (u16, u16)) -> Stage {
    let mut run = graphs::thirteen(true);
    for target in &mut run.targets {
        target.log = Some(format!("/home/dev/logs/{}.log", target.target));
    }
    for failure in &mut run.failures {
        failure.log = Some("/home/dev/logs/ui-bundle.log".into());
    }
    opened(with_run(run), size, Some(text(rows(100, None))))
}

#[test]
fn the_key_brings_the_picture_in_the_place_of_the_log_and_enter_brings_the_log() {
    let mut s = red(SHORT);
    let screen = s.screen(80, 20);
    says(&screen, &["row 00000", "v time line"]);
    never(&screen, &["[Time line]", "[Graph]"]);

    // The first press shows the picture that is kept, and the next one the other.
    s.press("v");
    let screen = s.screen(80, 20);
    says(&screen, &["[Time line]  Graph  v", "browser", "v graph"]);
    never(&screen, &["row 000", "↑↓ log"]);
    s.press("v");
    let screen = s.screen(80, 20);
    says(
        &screen,
        &[
            "Time line  [Graph] v",
            "✗ ui-bundle",
            "blocks 3",
            "↑↓ graph",
        ],
    );
    never(&screen, &["row 000", "Log of"]);

    s.press("enter");
    says(&s.screen(80, 20), &["row 00000", "Log of"]);
    s.press("esc");
    says(&s.screen(80, 20), &["Time line  [Graph] v"]);
}

#[test]
fn the_arrows_turn_the_graph_that_hides_the_log_and_leave_the_chosen_target() {
    let mut s = red(SHORT);
    let chosen = |s: &mut Stage| s.app().mode.opened().map(|run| (run.target, run.top));
    let before = chosen(&mut s);
    s.press("v v");
    let first = s.screen(80, 20);
    s.press("G");
    let last = s.screen(80, 20);
    assert_ne!(first, last);
    says(&last, &["Builds are not recorded one by one"]);
    s.press("g");
    let top = s.screen(80, 20);
    says(&top, &["gen-types"]);
    s.press("down");
    assert_ne!(top, s.screen(80, 20));
    s.press("up");
    assert_eq!(top, s.screen(80, 20));
    assert_eq!(chosen(&mut s), before, "nothing else moved");
}

#[test]
fn a_key_of_the_log_brings_it_back() {
    for keys in ["f", "/ r o w enter"] {
        let mut s = red(SHORT);
        s.press("v");
        never(&s.screen(80, 20), &["row 000"]);
        s.press(keys);
        says(&s.screen(80, 20), &["row 000"]);
    }
}

#[test]
fn where_both_have_room_the_key_takes_nothing_from_the_log() {
    for size in [(80, 30), (120, 40)] {
        let mut s = red(size);
        says(&s.screen(size.0, size.1), &["[Time line]", "row 00000"]);
        s.press("v");
        let screen = s.screen(size.0, size.1);
        says(&screen, &["[Graph]", "row 00000", "↑↓ log"]);
    }
}
