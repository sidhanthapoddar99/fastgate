//! What is off is turned on where the person is: by a key, by the mouse, on the row and in its box.

use super::*;
use crate::app::{Ask, Effect};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

const FIX: &str = "fastgate doctor --fix io-accounting";
const ROW: &str = "Bytes a run is writing right now";

/// The story, after the command did its part and before the next login.
fn waiting() -> Status {
    with_ability("io-accounting", |c| {
        c.enable = None;
        c.waits_for = Some("restart the computer, or log out of every session and in again".into());
    })
}

/// Every command that got the terminal.
fn ran(stage: &Stage) -> Vec<&str> {
    let ran = stage.did.iter().filter_map(|effect| match effect {
        Effect::RunHere(command) => Some(command.as_str()),
        _ => None,
    });
    ran.collect()
}

/// A click in the middle of the first `text` on the screen.
fn click(stage: &mut Stage, text: &str, (width, height): (u16, u16)) {
    let screen = stage.screen(width, height);
    let mut lines = screen.lines().enumerate();
    let found = lines.find_map(|(y, line)| {
        let before = &line[..line.find(text)?];
        Some((before.chars().count() + text.len() / 2, y))
    });
    let (x, y) = found.unwrap_or_else(|| panic!("no {text:?} on:\n{screen}"));
    let at = (x as u16, y as u16);
    stage.mouse(MouseEventKind::Down(MouseButton::Left), at);
}

#[test]
fn a_key_runs_the_command_from_the_row_and_from_its_box_at_every_width() {
    for size in [(80, 40), (120, 40), (200, 60)] {
        let mut stage = at_row(story(), "ability:io", "", size);
        let screen = stage.screen(size.0, size.1);
        assert!(screen.contains("f turn it on now"), "{screen}");
        stage.press("f");
        assert_eq!(ran(&stage), [FIX]);
        stage.press("enter");
        let boxed = stage.screen(size.0, size.1);
        assert!(boxed.contains("[turn it on now] Enter"), "{boxed}");
        assert!(boxed.contains("not recorded"), "{boxed}");
        assert!(!boxed.contains("still works"), "{boxed}");
        stage.press("enter");
        assert_eq!(ran(&stage), [FIX, FIX]);
    }
}

#[test]
fn a_click_on_the_button_does_the_same_and_one_beside_it_only_selects() {
    let size = (160, 40);
    let mut stage = stage(story(), "", size.0, size.1);
    click(&mut stage, "systemd does not share", size);
    assert_eq!(ran(&stage), [""; 0]);
    click(&mut stage, "[turn it on now] f", size);
    assert_eq!(ran(&stage), [FIX]);
    // Its box, at 80 columns too.
    for size in [size, (80, 40)] {
        let mut stage = at_row(story(), "ability:io", "enter", size);
        click(&mut stage, "[turn it on now] Enter", size);
        assert_eq!(ran(&stage), [FIX]);
        let mut stage = at_row(story(), "ability:io", "enter", size);
        click(&mut stage, "fastgate doctor", size);
        assert_eq!(ran(&stage), [""; 0], "the command's own text copies it");
    }
}

#[test]
fn after_the_command_the_row_is_read_again_and_says_what_is_still_to_do() {
    let mut stage = at_row(story(), "ability:io", "enter", (120, 40));
    let ended = |ended| Msg::RanHere {
        command: FIX.into(),
        ended,
    };
    stage.did.clear();
    stage.send(ended(Ok(())));
    assert!(stage.did.contains(&Effect::Ask(Ask::Refresh)));
    let screen = stage.screen(120, 40);
    assert!(
        screen.contains("`fastgate doctor --fix io-accounting` ended."),
        "{screen}"
    );
    stage.send(ended(Err("the command was stopped".into())));
    let screen = stage.screen(120, 40);
    assert!(screen.contains("the command was stopped"), "{screen}");

    for size in [(80, 40), (120, 40)] {
        let mut stage = at_row(waiting(), "ability:io", "", size);
        let screen = stage.screen(size.0, size.1);
        let row = line(&screen, ROW);
        assert!(row.contains("off") && row.contains(" login"), "{row}");
        assert!(!screen.contains("turn it on"), "{screen}");
        stage.press("f enter");
        let boxed = stage.screen(size.0, size.1);
        assert!(boxed.contains("off until your next login"), "{boxed}");
        assert!(boxed.contains("restart the computer"), "{boxed}");
        stage.press("enter");
        assert_eq!(ran(&stage), [""; 0], "there is nothing left to run");
    }
}

#[test]
fn every_ability_with_a_command_has_the_same_key() {
    let mut doc = story();
    let command = "sudo systemctl enable --now udisks2";
    if let Some(Part::Read(disks)) = &mut doc.disks {
        for disk in &mut disks.disks {
            disk.wear = Part::Unknown {
                why: "the udisks service is not running".into(),
            };
            disk.wear_fix = Some(command.into());
        }
    }
    let mut stage = at_row(doc, "ability:wear", "f enter enter", (120, 40));
    assert_eq!(ran(&stage), [command, command]);
    stage.press("esc down f");
    assert_eq!(ran(&stage).len(), 2, "a row that is on has none");
}
