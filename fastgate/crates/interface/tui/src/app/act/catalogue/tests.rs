//! The settings pop-up on the stage: the settings read when a page opens, a change sent to the
//! page's layer and its answer said, a refusal kept in the pop-up, and In force shown only.

use crate::app::Msg;
use crate::app::mode::{Mode, SettingPage, Step};
use crate::app::{Effect, Work};
use crate::catalogue::{Change, Layer, Value};
use crate::cx::Catalogued;
use crate::pages::Page;
use crate::testing::{Stage, story};

/// The stage on `page`, its settings read.
fn on(page: Page) -> Stage {
    let mut stage = Stage::new(story());
    stage.app().page = page;
    stage.wait(0);
    assert!(
        stage.did.contains(&Effect::Work(Work::ReadSettings)),
        "{:?}",
        stage.did
    );
    assert!(matches!(stage.app().catalogue, Catalogued::Read(_)));
    stage
}

/// Opens the pop-up of `key` on the open page, as Enter on its row does.
fn open(stage: &mut Stage, key: &str) {
    let app = stage.app();
    let Catalogued::Read(catalogue) = &app.catalogue else {
        panic!("not read");
    };
    let entry = catalogue.entries.iter().find(|e| e.key == key).cloned();
    let page = app.page_for(entry.expect("the story has it"));
    app.step(Step::Set(page));
}

fn sent(stage: &Stage) -> Vec<(Layer, String, Change)> {
    let sent = stage.did.iter().filter_map(|e| match e {
        Effect::Work(Work::SaveSetting { layer, key, change }) => {
            Some((*layer, key.clone(), change.clone()))
        }
        _ => None,
    });
    sent.collect()
}

fn said(stage: &mut Stage) -> String {
    match &stage.app().notice {
        Some(crate::app::Notice::Said(words)) => words.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_number_typed_on_global_is_saved_in_the_global_file_and_said() {
    let mut stage = on(Page::Global);
    open(&mut stage, "retention.listed-runs");
    let shown = stage.screen(120, 40);
    assert!(shown.contains("Where it is set"), "{shown}");
    assert!(shown.contains("New value for the global file"), "{shown}");
    stage.press("ctrl+u 200 enter");
    let change = Change::Set(Value::Number(200));
    assert_eq!(
        sent(&stage),
        [(Layer::Global, "retention.listed-runs".into(), change)]
    );
    assert!(matches!(stage.app().mode, Mode::Page), "the save closed it");
    assert_eq!(
        said(&mut stage),
        "retention.listed-runs: 200 saved in ~/.fastgate/fastgate.yaml."
    );
}

#[test]
fn q_and_digits_are_text_while_the_field_has_the_keys() {
    let mut stage = on(Page::Local);
    open(&mut stage, "checks.limit");
    stage.press("ctrl+u 9q");
    let Mode::Setting(SettingPage::Editor(editor)) = &stage.app().mode else {
        panic!("closed");
    };
    assert_eq!(editor.value(), Ok(Value::Text("9q".into())));
    stage.press("esc esc");
    assert!(
        matches!(stage.app().mode, Mode::Page),
        "the second Esc closes"
    );
    assert!(sent(&stage).is_empty());
}

#[test]
fn a_value_that_stays_below_another_says_what_is_in_force() {
    let mut stage = on(Page::Project);
    open(&mut stage, "checks.case-limit");
    let shown = stage.screen(120, 40);
    assert!(shown.contains("stands above this file"), "{shown}");
    stage.press("ctrl+u 7s enter");
    let change = Change::Set(Value::Text("7s".into()));
    assert_eq!(
        sent(&stage),
        [(Layer::Project, "checks.case-limit".into(), change)]
    );
    let words = said(&mut stage);
    assert!(
        words.ends_with("In force: 2s from FASTGATE_CASE_LIMIT."),
        "{words}"
    );
}

#[test]
fn a_boundary_s_setting_is_saved_in_the_boundary_s_own_file() {
    for (page, file) in [
        (Page::Project, ".fastgate/boundaries/core.yaml"),
        (Page::Local, ".fastgate/local/boundaries/core.yaml"),
    ] {
        let mut stage = on(page);
        open(&mut stage, "core.unit.limit");
        let shown = stage.screen(160, 40);
        assert!(
            shown.contains("Saves in ") && shown.contains(file),
            "{shown}"
        );
        stage.press("ctrl+u 7m enter");
        let words = said(&mut stage);
        assert!(words.contains(file), "{words}");
    }
}

#[test]
fn a_list_item_is_added_and_the_whole_list_saved_with_s() {
    let mut stage = on(Page::Project);
    open(&mut stage, "core.paths");
    stage.press("a build.rs enter s");
    let items = ["crates/**", "build.rs", "Cargo.toml", "Cargo.lock"].map(str::to_owned);
    let change = Change::Set(Value::List(items.to_vec()));
    assert_eq!(
        sent(&stage),
        [(Layer::Project, "core.paths".into(), change)]
    );
}

#[test]
fn remove_takes_the_value_out_of_this_file() {
    let mut stage = on(Page::Local);
    open(&mut stage, "checks.limit");
    stage.press("esc end enter");
    assert_eq!(
        sent(&stage),
        [(Layer::Local, "checks.limit".into(), Change::Remove)]
    );
    let words = said(&mut stage);
    assert!(words.contains("is taken out of"), "{words}");
    assert!(
        words.ends_with("In force: 6m from the project file."),
        "{words}"
    );
}

#[test]
fn a_refusal_stays_in_the_pop_up_beside_the_value() {
    let mut stage = on(Page::Global);
    // With no pop-up open, a refusal is said under the page.
    stage.send(Msg::SettingSaved {
        layer: Layer::Global,
        key: "checks.limit".into(),
        saved: Err("a limit must be a duration".into()),
    });
    assert!(matches!(
        stage.app().notice,
        Some(crate::app::Notice::Failed(_))
    ));
    open(&mut stage, "checks.limit");
    // The story saves whatever it is given, so the program's refusal is sent as it would come.
    stage.press("ctrl+u 5x");
    stage.send(Msg::SettingSaved {
        layer: Layer::Global,
        key: "checks.limit".into(),
        saved: Err("`5x` is no duration".into()),
    });
    let shown = stage.screen(120, 40);
    assert!(matches!(stage.app().mode, Mode::Setting(_)), "{shown}");
    assert!(shown.contains("Not saved: `5x` is no duration"), "{shown}");
}

#[test]
fn in_force_shows_every_place_and_changes_nothing() {
    let mut stage = on(Page::InForce);
    open(&mut stage, "checks.limit");
    let shown = stage.screen(120, 40);
    assert!(shown.contains("checks · limit  in force"), "{shown}");
    assert!(shown.contains("local/fastgate.yaml:2"), "{shown}");
    assert!(shown.contains("Change it on the Global, Project or Project local page."));
    stage.press("s enter");
    assert!(sent(&stage).is_empty());
}

#[test]
fn a_key_the_layer_cannot_hold_is_shown_with_where_to_change_it() {
    let mut stage = on(Page::Project);
    open(&mut stage, "reserve.cpu");
    let shown = stage.screen(120, 40);
    assert!(
        shown.contains("The project file cannot hold it."),
        "{shown}"
    );
    assert!(shown.contains("Change it on the Global page."), "{shown}");
}

#[test]
fn opening_another_settings_page_reads_the_settings_again() {
    let mut stage = on(Page::Project);
    let before = stage.did.len();
    stage.press("8");
    let again = stage.did[before..]
        .iter()
        .filter(|e| **e == Effect::Work(Work::ReadSettings));
    assert_eq!(again.count(), 1);
}
