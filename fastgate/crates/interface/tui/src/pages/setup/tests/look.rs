//! Setup's choices: a row each with its pick, and a pop-up over the list that changes one.

use super::{at_row, line, stage};
use crate::app::mode::{Mode, SettingPage};
use crate::app::{Effect, Msg, Work};
use crate::testing::{Stage, story};
use crate::theme::Scheme;
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

/// The row of the theme's choice.
const THEME: &str = "choice:theme";
/// The row of the cores' choice.
const CORES: &str = "choice:reserve.cpu";
/// The row of the stored passes' choice.
const PASSES: &str = "choice:retention.max-pass-bytes";

fn click(stage: &mut Stage, at: (u16, u16)) {
    stage.mouse(MouseEventKind::Down(MouseButton::Left), at);
}

/// Where the screen shows `text`, as a column and a row.
fn find(shown: &str, text: &str) -> (u16, u16) {
    let (row, column) = shown
        .lines()
        .enumerate()
        .find_map(|(row, l)| l.find(text).map(|at| (row, l[..at].chars().count())))
        .unwrap_or_else(|| panic!("no {text:?} in\n{shown}"));
    (column as u16, row as u16)
}

fn saves(stage: &Stage) -> Vec<(String, usize)> {
    let saved = stage.did.iter().filter_map(|e| match e {
        Effect::Work(Work::SaveSetup { key, picked }) => Some((key.clone(), *picked)),
        _ => None,
    });
    saved.collect()
}

/// The pick of the open pop-up's choice.
fn picked(stage: &mut Stage) -> Option<usize> {
    match &stage.app().mode {
        Mode::Setting(SettingPage::Choice(choice)) => Some(choice.picked),
        _ => None,
    }
}

#[test]
fn every_choice_of_setup_is_a_row_with_its_pick_and_the_recommended_one() {
    let shown = stage(story(), "", 160, 120).screen(160, 120);
    for (title, pick) in [
        ("Colours of the live view", "violet"),
        ("Cores tests may use", "24 cores (75%)"),
        ("Tips after a run", "on"),
        ("Stored passes, and their room per project", "512 MiB"),
        ("Clean old Rust builds: after how many days", "2 days"),
        (
            "Clean old Rust builds: copies of each crate always kept",
            "8 copies",
        ),
    ] {
        let row = line(&shown, title);
        assert!(row.contains(pick) && row.contains("✓ recommended"), "{row}");
    }
    assert!(
        !shown.contains("Enter takes the next one"),
        "no theme row:\n{shown}"
    );
}

#[test]
fn enter_opens_a_choice_over_the_list_and_esc_or_left_closes_it_unsaved() {
    let mut stage = at_row(story(), CORES, "", (120, 40));
    let list = stage.screen(120, 40);
    stage.press("enter");
    assert!(matches!(stage.app().mode, Mode::Setting(_)));
    let open = stage.screen(120, 40);
    assert!(line(&open, "Cores").contains('╭'), "{open}");
    assert!(open.contains("Tests use 24 of 32 cores"), "{open}");
    assert!(
        open.contains("Enter save") && open.contains("Esc close"),
        "{open}"
    );
    stage.press("down esc");
    assert_eq!(stage.screen(120, 40), list);
    stage.press("enter down left");
    assert_eq!(stage.screen(120, 40), list, "← closes too");
    assert!(saves(&stage).is_empty(), "{:?}", stage.did);
}

#[test]
fn the_arrows_move_the_pick_and_enter_saves_its_key_and_index() {
    let mut stage = at_row(story(), CORES, "", (120, 40));
    stage.press("enter down j k down enter");
    assert_eq!(saves(&stage), [("reserve.cpu".to_owned(), 2)]);
    assert!(matches!(stage.app().mode, Mode::Page));
    let shown = stage.screen(120, 40);
    assert!(
        shown.contains("Cores tests may use: 28 cores (90%), saved in"),
        "{shown}"
    );
}

#[test]
fn left_and_right_move_within_a_shared_row() {
    let mut stage = at_row(story(), CORES, "", (120, 40));
    stage.press("enter end");
    let last = picked(&mut stage).expect("open");
    stage.press("left");
    assert_eq!(
        picked(&mut stage),
        Some(last - 1),
        "within manual, ← does not close"
    );
    stage.press("right");
    assert_eq!(picked(&mut stage), Some(last));
}

#[test]
fn the_room_for_passes_is_set_by_hand_on_a_slider_with_the_chart_under_it() {
    let size = (160, 60);
    let mut stage = at_row(story(), PASSES, "enter", size);
    let open = stage.screen(size.0, size.1);
    let title = "Stored passes, and their room per project";
    let box_titles = open
        .lines()
        .filter(|l| l.contains(&format!("Setup · {title}")));
    assert_eq!(box_titles.count(), 1, "{open}");
    for said in ["○ manual", "First run", "Last month's branch", "Enter save"] {
        assert!(open.contains(said), "{said}\n{open}");
    }
    assert!(
        !open.contains("←→ change"),
        "no amount to change yet\n{open}"
    );
    // Off the presets onto the manual row, which starts on the recommended room.
    stage.press("down down");
    let manual = stage.screen(size.0, size.1);
    assert!(
        line(&manual, "● manual").contains("‹ 512 MiB ›"),
        "{manual}"
    );
    let track = line(&manual, "128 MiB  ");
    assert!(track.contains('●') && track.contains("16 GiB"), "{manual}");
    assert!(manual.contains("←→ change"), "{manual}");
    // One step is 128 MiB, and a leap is 1 GiB.
    stage.press("right");
    assert!(stage.screen(size.0, size.1).contains("‹ 640 MiB ›"));
    stage.press("pgup pgup pgdn");
    assert!(stage.screen(size.0, size.1).contains("‹ 1.625 GiB ›"));
    stage.press("enter");
    let shown = stage.screen(size.0, size.1);
    assert!(
        shown.contains(&format!("{title}: 1.625 GiB, saved in")),
        "{shown}"
    );
}

#[test]
fn a_save_that_changes_nothing_says_so_and_a_failed_one_says_why() {
    let mut stage = at_row(story(), CORES, "", (120, 40));
    stage.send(Msg::SetupSaved {
        key: "reserve.cpu".into(),
        picked: 0,
        saved: Ok(Vec::new()),
    });
    let shown = stage.screen(120, 40);
    assert!(
        shown.contains("was saved already. Nothing changed."),
        "{shown}"
    );
    stage.send(Msg::SetupSaved {
        key: "reserve.cpu".into(),
        picked: 0,
        saved: Err("the file is read-only".into()),
    });
    let shown = stage.screen(120, 40);
    assert!(
        shown.contains("is not saved: the file is read-only"),
        "{shown}"
    );
}

#[test]
fn the_theme_shows_as_it_is_picked_and_takes_hold_once_saved() {
    let mut stage = at_row(story(), THEME, "", (120, 40));
    stage.press("enter down");
    assert_eq!(stage.app().theme.scheme, Scheme::Violet, "not saved yet");
    stage.press("enter");
    assert_eq!(saves(&stage), [("theme".to_owned(), 1)]);
    assert_eq!(stage.app().theme.scheme, Scheme::ALL[1]);
}

#[test]
fn a_click_opens_a_row_picks_an_option_and_outside_closes() {
    let mut stage = stage(story(), "", 120, 40);
    let shown = stage.screen(120, 40);
    // The first click selects the row; a click on the selected row opens it.
    let row = find(&shown, "Cores tests may use");
    click(&mut stage, row);
    assert!(!matches!(stage.app().mode, Mode::Setting(_)));
    click(&mut stage, row);
    let open = stage.screen(120, 40);
    assert!(matches!(stage.app().mode, Mode::Setting(_)), "{open}");
    click(&mut stage, find(&open, "28 cores (90%)"));
    assert_eq!(picked(&mut stage), Some(2));
    click(&mut stage, (0, 0));
    assert!(matches!(stage.app().mode, Mode::Page));
    assert!(saves(&stage).is_empty(), "a click outside saves nothing");
}

#[test]
fn until_the_choices_are_read_the_theme_row_stands_in_and_says_why() {
    let mut stage = Stage::new(story());
    stage.app().offered = crate::cx::Offered::Failed("the home cannot be read".into());
    stage.press("@Global");
    let shown = stage.screen(200, 120);
    assert!(shown.contains("violet, 1 of 9"), "{shown}");
    assert!(
        shown.contains("could not be read: the home cannot be read"),
        "{shown}"
    );
}

#[test]
fn the_three_machine_bars_name_both_limits_at_eighty_columns() {
    for (key, keys, max) in [
        ("reserve.cpu", "enter down down down", "32 cores"),
        ("reserve.memory", "enter down", "100%"),
        (
            "ram.budget",
            "enter end pgup pgup pgup pgup pgup pgup pgup",
            "64 GiB",
        ),
    ] {
        let screen = at_row(story(), &format!("choice:{key}"), keys, (80, 24)).screen(80, 24);
        assert!(
            screen.contains("Recommended up to") && screen.contains(&format!("Maximum {max}")),
            "{key}\n{screen}"
        );
        assert!(screen.contains("Esc close"), "{screen}");
        if key == "ram.budget" {
            assert!(screen.contains("remount,size=64G"), "{screen}");
        } else {
            assert!(screen.contains("slow down"), "{screen}");
        }
    }
}
