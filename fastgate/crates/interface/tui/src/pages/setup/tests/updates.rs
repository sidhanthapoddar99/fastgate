//! The Updates rows at the end of Global's General box: their order, each state's words, and what
//! Enter does in each.

use super::{GLOBAL, IN_FORCE, line, rows_of, stage, to};
use crate::app::{Effect, Msg, Work};
use crate::catalogue::{Change, Layer, Value};
use crate::testing::{Stage, newer, placed, story};
use crate::theme::{Role, Scheme, Theme};
use crate::updates::{Errand, Updates, UpgradeMove};

const SIZE: (u16, u16) = (160, 60);
const DAILY: &str = "Check once a day";
const LOOK: &str = "Check for updates now";
const INSTALL: &str = "Install update";

/// Global of a program that knows this much, on the row whose key starts so.
fn at(known: Updates, starts: &str, (width, height): (u16, u16)) -> Stage {
    let mut stage = Stage::reading().theme(Theme::exact(Scheme::Violet));
    stage.updates.known = known;
    stage.document(story());
    stage.styled(width, height);
    stage.press(GLOBAL);
    let down = to(&mut stage, starts);
    stage.press(&down);
    stage
}

fn current() -> Updates {
    crate::testing::Answers::default().known
}

fn errands(stage: &Stage) -> Vec<Errand> {
    let asked = stage.did.iter().filter_map(|e| match e {
        Effect::Updates(errand) => Some(*errand),
        _ => None,
    });
    asked.collect()
}

fn screen(stage: &Stage) -> String {
    stage.screen(SIZE.0, SIZE.1)
}

/// The role's colour where `sign` first stands on the line that holds `row`.
fn is_drawn_in(stage: &Stage, row: &str, sign: &str, role: Role) -> bool {
    let text = screen(stage);
    let y = rows_of(&text, &[row])[0];
    let line = line(&text, row);
    let at = line
        .find(sign)
        .unwrap_or_else(|| panic!("no {sign} in {line}"));
    let x = line[..at].chars().count();
    let cell = |n: usize| u16::try_from(n).expect("fits");
    let buffer = stage.styled(SIZE.0, SIZE.1);
    let color = Theme::exact(Scheme::Violet).span(role, sign).style.fg;
    Some(buffer[(cell(x), cell(y))].fg) == color
}

#[test]
fn the_rows_stand_last_in_general_under_their_heading() {
    let shown = stage(story(), "", SIZE.0, SIZE.1).screen(SIZE.0, SIZE.1);
    let order = [
        "╭ General ",
        "│ Tips after a run ",
        "│ Updates ",
        DAILY,
        LOOK,
        INSTALL,
        "╭ Checks ",
    ];
    let rows = rows_of(&shown, &order);
    assert!(rows.is_sorted(), "{rows:?}\n{shown}");
    assert!(line(&shown, DAILY).contains("● on"), "{shown}");
    assert!(line(&shown, LOOK).contains("you have 0.1.230"), "{shown}");
    assert!(line(&shown, INSTALL).contains("no update found"), "{shown}");
}

#[test]
fn only_global_has_the_rows_and_in_force_lists_the_setting() {
    let shown = super::on(story(), IN_FORCE, "", SIZE).screen(SIZE.0, SIZE.1);
    assert!(line(&shown, "check-updates").contains("yes"), "{shown}");
    for row in [DAILY, LOOK, INSTALL] {
        assert!(!shown.contains(row), "{shown}");
    }
}

#[test]
fn what_is_known_is_asked_for_once_after_the_first_document() {
    let mut stage = Stage::reading();
    stage.wait(1_000);
    assert_eq!(errands(&stage), []);
    for _ in 0..3 {
        stage.document(story());
        stage.wait(1_000);
    }
    assert_eq!(errands(&stage), [Errand::Read]);
}

#[test]
fn the_day_s_look_is_turned_off_in_the_global_file() {
    let mut stage = at(current(), "setting:check-updates", SIZE);
    assert!(is_drawn_in(&stage, DAILY, "●", Role::Ok));
    stage.press("enter down enter");
    let saved = Effect::Work(Work::SaveSetting {
        layer: Layer::Global,
        key: "check-updates".into(),
        change: Change::Set(Value::Flag(false)),
    });
    assert!(stage.did.contains(&saved), "{:?}", stage.did);
    assert!(line(&screen(&stage), DAILY).contains("○ off"));
    assert!(is_drawn_in(&stage, DAILY, "○", Role::Dim));
}

#[test]
fn the_setting_is_found_by_its_key_and_by_its_words() {
    for words in ["check-updates", "once"] {
        let shown = stage(story(), &format!("/ {words} enter"), SIZE.0, SIZE.1);
        let shown = shown.screen(SIZE.0, SIZE.1);
        assert!(shown.contains(DAILY), "{words}\n{shown}");
        assert!(!shown.contains(INSTALL), "{words}\n{shown}");
    }
}

#[test]
fn a_look_says_it_looks_and_then_what_it_found() {
    let mut stage = at(current(), "update:look", SIZE);
    stage.updates.look = None;
    stage.press("enter enter");
    assert_eq!(errands(&stage), [Errand::Read, Errand::Look]);
    let shown = screen(&stage);
    assert!(line(&shown, LOOK).contains("looking…"), "{shown}");
    assert!(shown.contains("already looking"), "{shown}");
    stage.send(Msg::Updates(UpgradeMove::Looked(Ok(newer()))));
    let shown = screen(&stage);
    assert!(line(&shown, INSTALL).contains("0.1.231 is out"), "{shown}");
    assert!(shown.contains("fastgate 0.1.231 is out. You have 0.1.230."));
    assert!(is_drawn_in(&stage, INSTALL, "0.1.231", Role::Ok));
}

#[test]
fn a_look_that_finds_nothing_and_one_that_fails_say_so() {
    let mut stage = at(current(), "update:look", SIZE);
    stage.press("enter");
    let shown = screen(&stage);
    assert!(shown.contains("No newer fastgate was found."), "{shown}");
    stage.updates.look = Some(Err("github.com did not answer".into()));
    stage.press("enter");
    let shown = screen(&stage);
    let said = "The look for a newer fastgate failed: github.com did not answer";
    assert!(shown.contains(said), "{shown}");
    assert!(line(&shown, LOOK).contains("you have 0.1.230"), "{shown}");
}

#[test]
fn an_install_says_each_step_and_starts_once() {
    let mut stage = at(newer(), "update:install", SIZE);
    stage.updates.install = None;
    stage.press("enter enter");
    assert_eq!(errands(&stage), [Errand::Read, Errand::Install]);
    let shown = screen(&stage);
    assert!(line(&shown, INSTALL).contains("installing 0.1.231…"));
    assert!(shown.contains("0.1.231 is already being installed"));
    stage.send(Msg::Updates(UpgradeMove::Installed(Ok(placed(1)))));
    let shown = screen(&stage);
    assert!(line(&shown, INSTALL).contains("0.1.231 installed"));
    assert!(
        shown.contains("fastgate 0.1.231 is installed, the view restarts when you pause · R now"),
        "{shown}"
    );
    assert!(!shown.contains("is out"), "{shown}");
    stage.press("R");
    let last = stage.did.last();
    assert!(
        matches!(last, Some(Effect::Restart(_))),
        "the same restart follows: {last:?}"
    );
}

#[test]
fn another_program_put_in_place_from_elsewhere_offers_the_restart_on_every_page() {
    let mut stage = at(current(), "update:install", SIZE);
    stage.send(Msg::Updates(UpgradeMove::Replaced(Some(
        crate::updates::InPlace {
            version: "0.1.232".into(),
            ..placed(1)
        },
    ))));
    let said = "fastgate 0.1.232 is installed";
    let shown = screen(&stage);
    assert!(
        line(&shown, INSTALL).contains("0.1.232 installed"),
        "{shown}"
    );
    let foot = |shown: &str| {
        shown
            .lines()
            .last()
            .expect("a foot")
            .contains("R restart now")
    };
    for keys in ["1", "3 >harbor", "4", "3 >harbor enter", "?"] {
        stage.press("esc esc");
        stage.press(keys);
        for (width, height) in [SIZE, (80, 24)] {
            let shown = stage.screen(width, height);
            assert!(shown.contains(said), "{keys}: {shown}");
            assert!(foot(&shown), "{keys}: {shown}");
        }
    }
    // In a text that is typed, `R` is a letter.
    stage.press("esc esc 1 enter /");
    assert!(!foot(&screen(&stage)));
    stage.press("esc R");
    assert!(matches!(stage.did.last(), Some(Effect::Restart(_))));
}

#[test]
fn an_install_that_fails_says_why_and_can_start_again() {
    let mut stage = at(newer(), "update:install", SIZE);
    stage.updates.install = Some(Err("the disk is full".into()));
    stage.press("enter");
    let shown = screen(&stage);
    let said = "The update is not installed: the disk is full";
    assert!(shown.contains(said), "{shown}");
    assert!(line(&shown, INSTALL).contains("0.1.231 is out"), "{shown}");
    stage.press("enter");
    assert_eq!(
        errands(&stage),
        [Errand::Read, Errand::Install, Errand::Install]
    );
}

#[test]
fn nothing_to_install_is_dim_and_enter_says_there_is_none() {
    let mut stage = at(current(), "update:install", SIZE);
    assert!(is_drawn_in(&stage, INSTALL, "no update", Role::Dim));
    stage.press("enter");
    assert_eq!(errands(&stage), [Errand::Read]);
    let shown = screen(&stage);
    assert!(shown.contains("No newer fastgate is known."), "{shown}");
}

#[test]
fn a_copy_that_cannot_be_updated_says_the_whole_reason_on_enter() {
    let why = "this is a development build, which no release replaces, so it stays as it is";
    let known = Updates {
        cannot: Some(why.into()),
        ..current()
    };
    let mut stage = at(known, "update:install", SIZE);
    let shown = screen(&stage);
    let row = line(&shown, INSTALL);
    assert!(row.contains("cannot update"), "{row}");
    assert!(row.contains("this is a dev") && row.contains('…'), "{row}");
    assert!(is_drawn_in(&stage, INSTALL, "cannot", Role::Dim));
    stage.press("enter");
    assert_eq!(errands(&stage), [Errand::Read]);
    // The notice may wrap, so it is read as words.
    let shown = screen(&stage);
    let words: Vec<&str> = shown.split_whitespace().collect();
    assert!(words.join(" ").contains("so it stays as it is."), "{shown}");
}

#[test]
fn the_head_bar_names_a_newer_version_at_every_width() {
    for (width, height) in [(80, 24), (120, 40), (200, 60)] {
        let mut stage = Stage::reading();
        stage.updates.known = newer();
        stage.document(story());
        let head = |stage: &Stage| {
            let screen = stage.screen(width, height);
            line(&screen, "◆ fastgate").to_owned()
        };
        let news = "fastgate  0.1.230 · 0.1.231 is out";
        assert!(head(&stage).contains(news), "{}", head(&stage));
        assert!(head(&stage).contains("14:32:07"), "{}", head(&stage));
    }
    let shown = Stage::new(story()).screen(120, 40);
    assert!(!shown.contains("is out"), "{shown}");
}

#[test]
fn a_small_window_without_colour_says_each_state_in_words() {
    let shown = |known: Updates, starts: &str| {
        let stage = at(known, starts, (80, 24));
        stage.theme(Theme::plain(Scheme::Violet)).screen(80, 24)
    };
    let newest = shown(newer(), "update:install");
    assert!(line(&newest, DAILY).contains("● on"), "{newest}");
    assert!(line(&newest, INSTALL).contains("0.1.231 is out"));
    let none = shown(current(), "update:install");
    assert!(line(&none, INSTALL).contains("none found"), "{none}");
    assert!(line(&none, LOOK).contains("0.1.230"), "{none}");
}
