//! The editor on the story's settings: what each kind starts from, what Enter and `s` hand back,
//! and what the field takes.

use super::value::plain;
use super::*;
use crate::catalogue::{Catalogue, Change, Layer, Value};
use crate::testing::catalogue::story;

fn entry(key: &str) -> Entry {
    let Catalogue { entries, .. } = story();
    let found = entries.into_iter().find(|e| e.key == key);
    found.unwrap_or_else(|| panic!("the story has no {key}"))
}

fn editor(key: &str, layer: Layer) -> Editor {
    Editor::new(entry(key), Some((layer, "fastgate.yaml".to_owned())), None)
}

fn typed(editor: &mut Editor, text: &str) {
    for c in text.chars() {
        editor.typed(Edit::Add(c));
    }
}

#[test]
fn a_flag_starts_on_its_value_and_enter_saves_the_one_picked() {
    let mut on = editor("show-insights", Layer::Global);
    assert_eq!(on.rows(), [Row::Option(0), Row::Option(1), Row::Remove]);
    assert_eq!(on.at, 1, "the global file says false");
    on.step(-1);
    assert_eq!(on.enter(), Some(Change::Set(Value::Flag(true))));
}

#[test]
fn one_of_offers_each_value_with_its_meaning() {
    let mut reuse = editor("checks.reuse", Layer::Project);
    let Draft::Pick { options, picked } = &reuse.draft else {
        panic!("{:?}", reuse.draft);
    };
    assert_eq!(options.len(), 3);
    let label = options[*picked].label.as_str();
    assert_eq!(label, "whole", "the project file says it");
    reuse.step(1);
    let change = Change::Set(Value::Text("false".into()));
    assert_eq!(reuse.save(), Some(change));
}

#[test]
fn a_number_is_typed_at_the_cursor_and_checked_against_its_bounds() {
    let mut listed = editor("retention.listed-runs", Layer::Global);
    assert!(listed.typing, "a field has the keys at once");
    assert_eq!(
        listed.draft,
        Draft::Text {
            text: "2500".into(),
            cursor: 4
        }
    );
    listed.cursor(i8::MIN);
    listed.cursor(1);
    listed.typed(Edit::Back);
    typed(&mut listed, "7");
    assert_eq!(listed.value(), Ok(Value::Number(7500)));
    listed.typed(Edit::All);
    typed(&mut listed, "12");
    assert!(listed.problem().is_some());
    assert_eq!(listed.enter(), None, "a wrong number is kept back");
    assert!(listed.refused.is_some());
    typed(&mut listed, "0");
    assert_eq!(listed.enter(), Some(Change::Set(Value::Number(120))));
}

#[test]
fn a_text_starts_from_the_value_in_force_when_this_file_has_none() {
    let limit = editor("checks.limit", Layer::Global);
    assert_eq!(
        limit.draft,
        Draft::Text {
            text: "4m".into(),
            cursor: 2
        }
    );
    assert_eq!(
        limit.rows(),
        [Row::Field],
        "the global file has nothing to remove"
    );
}

#[test]
fn a_list_adds_edits_and_deletes_items_and_saves_them_all() {
    let mut paths = editor("core.paths", Layer::Project);
    assert_eq!(paths.rows().len(), 5, "three items, add, remove");
    paths.item(1);
    assert!(paths.typing);
    typed(&mut paths, "build.rs");
    assert_eq!(paths.enter(), None, "Enter ends the item");
    assert!(!paths.typing);
    paths.select(0);
    paths.item(-1);
    let saved = paths.save();
    let items = ["build.rs", "Cargo.toml", "Cargo.lock"].map(str::to_owned);
    assert_eq!(saved, Some(Change::Set(Value::List(items.to_vec()))));
}

#[test]
fn an_item_left_empty_goes_and_esc_lets_the_keys_go_before_it_closes() {
    let mut paths = editor("core.paths", Layer::Project);
    paths.item(1);
    assert!(paths.back(), "the item had the keys");
    assert!(!paths.back(), "now Esc closes");
    assert_eq!(paths.rows().len(), 5);
}

#[test]
fn remove_says_what_is_in_force_after_and_what_stands_above() {
    let mut limit = editor("checks.limit", Layer::Local);
    assert_eq!(limit.after_remove().map(|h| h.value), Some("\"6m\"".into()));
    limit.select(limit.rows().len() - 1);
    assert_eq!(limit.enter(), Some(Change::Remove));
    let case = editor("checks.case-limit", Layer::Project);
    let above = case.above().expect("the variable wins");
    assert_eq!(place(&above.from), "FASTGATE_CASE_LIMIT");
}

#[test]
fn a_list_that_its_file_writes_as_one_text_starts_as_that_item() {
    let mut paths = entry("core.paths");
    paths.set[0].value = "\"src/**\"".into();
    let editor = Editor::new(paths, Some((Layer::Project, "core.yaml".into())), None);
    let one = Value::List(vec!["src/**".into()]);
    assert_eq!(editor.value(), Ok(one));
}

#[test]
fn a_setting_shown_only_saves_nothing() {
    let mut shown = Editor::new(entry("vulnerabilities.accept"), None, Some("why".into()));
    assert!(!shown.edits());
    assert_eq!(shown.rows(), []);
    assert_eq!(shown.save(), None);
}

#[test]
fn values_read_as_a_person_says_them() {
    assert_eq!(plain("\"2 GiB\""), "2 GiB");
    assert_eq!(plain("[\"a\", \"b\"]"), "a, b");
    assert_eq!(plain("8"), "8");
    assert_eq!(said(&Value::List(vec!["a".into(), "b".into()])), "a, b");
}
