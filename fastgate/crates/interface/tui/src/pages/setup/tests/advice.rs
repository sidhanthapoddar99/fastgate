//! What fastgate recommends on Global: a word on every row, one key that takes a row's option, and
//! one that lists every option not taken before it takes them all.

use super::{at_row, line, stage};
use crate::app::mode::{Mode, SettingPage};
use crate::app::{Effect, Work};
use crate::pages::setup::advice::{Offer, Preview};
use crate::testing::{Stage, story};

const WIDE: (u16, u16) = (200, 120);

fn taken(stage: &Stage) -> Vec<Vec<String>> {
    let taken = stage.did.iter().filter_map(|e| match e {
        Effect::Work(Work::TakeAdvice(keys)) => Some(keys.clone()),
        _ => None,
    });
    taken.collect()
}

#[test]
fn every_setting_says_its_recommended_value_or_who_decides() {
    let shown = stage(story(), "", WIDE.0, WIDE.1).screen(WIDE.0, WIDE.1);
    for (setting, says) in [
        // Set to something else, not set, without a default, and one that only the machine has
        // and fastgate works out while it is unset.
        ("listed-runs", "1000"),
        ("│ limit ", "✓ recommended"),
        ("target-dir ", "up to project"),
        ("log.dir", "✓ recommended"),
    ] {
        let row = line(&shown, setting);
        assert!(row.contains(says), "{setting}: {says}\n{row}");
    }
}

#[test]
fn d_takes_the_recommended_value_of_one_setting_and_says_where() {
    let mut stage = at_row(story(), "setting:retention.listed-runs", "d", WIDE);
    assert_eq!(taken(&stage), [["retention.listed-runs".to_owned()]]);
    let shown = stage.screen(WIDE.0, WIDE.1);
    let said = "retention.listed-runs: the recommended value, saved in ~/.fastgate/fastgate.yaml.";
    assert!(shown.contains(said), "{shown}");
    assert!(
        line(&shown, "listed-runs ").contains("✓ recommended"),
        "{shown}"
    );
    stage.press("d");
    assert_eq!(taken(&stage).len(), 1, "nothing is left to take");
}

#[test]
fn d_on_a_choice_of_setup_takes_its_recommended_option() {
    let keys = "enter down enter d";
    let stage = at_row(story(), "choice:reserve.cpu", keys, WIDE);
    assert_eq!(taken(&stage), [["reserve.cpu".to_owned()]]);
    let shown = stage.screen(WIDE.0, WIDE.1);
    assert!(line(&shown, "Cores tests may use").contains("✓ recommended"));
}

#[test]
fn a_row_that_the_project_decides_takes_nothing() {
    let stage = at_row(story(), "setting:languages.rust.target-dir", "d", WIDE);
    assert!(taken(&stage).is_empty());
    let shown = stage.screen(WIDE.0, WIDE.1);
    let said = "Nothing is recommended here (up to project).";
    assert!(shown.contains(said), "{shown}");
}

#[test]
fn all_of_them_are_listed_first_and_esc_changes_nothing() {
    let keys = "enter down enter D";
    let mut stage = at_row(story(), "choice:reserve.cpu", keys, WIDE);
    let open = stage.screen(WIDE.0, WIDE.1);
    assert!(
        open.contains("Take the recommended option of 2 settings"),
        "{open}"
    );
    assert!(open.contains("16 cores (50%) → 24 cores (75%)"), "{open}");
    assert!(
        line(&open, "2500 → 1000").contains("retention.listed-runs"),
        "{open}"
    );
    stage.press("esc");
    assert!(taken(&stage).is_empty(), "{:?}", stage.did);
    stage.press("D enter");
    assert!(matches!(stage.app().mode, Mode::Page));
    let one_write = [["reserve.cpu", "retention.listed-runs"].map(str::to_owned)];
    assert_eq!(taken(&stage), one_write);
    stage.press("D");
    assert!(matches!(stage.app().mode, Mode::Page), "nothing is left");
}

#[test]
fn a_long_list_of_changes_scrolls_to_its_last_one() {
    let mut stage = stage(story(), "", 80, 24);
    let offer = |n: usize| Offer {
        key: format!("a.key-{n}"),
        title: format!("a.key-{n}"),
        now: "1".into(),
        to: "3 >harbor".into(),
    };
    let offers = (1..=60).map(offer).collect();
    stage.app().mode = Mode::Setting(SettingPage::Advice(Preview { offers, top: 0 }));
    assert!(!stage.screen(80, 24).contains("a.key-60"));
    stage.press("end");
    let shown = stage.screen(80, 24);
    assert!(
        shown.contains("a.key-60") && shown.contains("to 60"),
        "{shown}"
    );
}

#[test]
fn the_other_pages_take_no_advice() {
    let mut stage = Stage::new(story());
    stage.press("9 d D");
    assert!(taken(&stage).is_empty() && matches!(stage.app().mode, Mode::Page));
}
