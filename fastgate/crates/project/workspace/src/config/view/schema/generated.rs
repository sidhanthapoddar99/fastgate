//! The schemas as the config types generate them, and the check that the committed files are those.
//!
//! `FASTGATE_WRITE_GOLDEN=1` writes the files again after a deliberate change.

use super::File;
use crate::config::form::keys::words::Language;
use crate::config::form::keys::{boundary, home, language, project, recipe, resource, rules, skip};
use crate::config::view::files::comment::{self, Normal};
use regex::Regex;
use schemars::schema_for;
use serde_json::{Value, json};
use std::path::Path;

/// The name of the schema of one kind of file.
fn name(file: File) -> String {
    let kind = match file {
        File::Project => return "fastgate.schema.json".to_owned(),
        File::Language(language) => format!("language-{}", language.word()),
        File::Recipe => "recipe".to_owned(),
        File::Resource => "resource".to_owned(),
        File::Boundary => "boundary".to_owned(),
        File::Rules => "rules".to_owned(),
        File::Skip => "skip".to_owned(),
        File::Home => "home".to_owned(),
        File::HomeRust => "home-rust".to_owned(),
    };
    format!("fastgate.{kind}.schema.json")
}

fn generate(file: File) -> Value {
    let schema = match file {
        File::Project => schema_for!(project::Project),
        File::Language(Language::Rust) => schema_for!(language::Rust),
        File::Language(Language::Python) => schema_for!(language::Python),
        File::Language(Language::TypeScript) => schema_for!(language::TypeScript),
        File::Language(Language::JavaScript) => schema_for!(language::JavaScript),
        File::Language(Language::Go) => schema_for!(language::Go),
        File::Language(Language::C) => schema_for!(language::C),
        File::Language(Language::CSharp) => schema_for!(language::CSharp),
        File::Recipe => schema_for!(recipe::Recipe),
        File::Resource => schema_for!(resource::Resource),
        File::Boundary => schema_for!(boundary::Boundary),
        File::Rules => schema_for!(rules::RuleFile),
        File::Skip => schema_for!(Vec<skip::Skip>),
        File::Home => schema_for!(home::Home),
        File::HomeRust => schema_for!(home::HomeRust),
    };
    let mut schema = schema.to_value();
    schema["title"] = file.path().into();
    finish(&mut schema);
    schema
}

/// What the types cannot say to schemars, for each value inside `schema`.
fn finish(schema: &mut Value) {
    without_null(schema);
    bare_text(schema);
    normal_values(schema);
    match schema {
        Value::Object(map) => map.values_mut().for_each(finish),
        Value::Array(items) => items.iter_mut().for_each(finish),
        _ => {}
    }
}

/// An `Option` is a key that may be left out. A key with nothing after it is a fault at load.
fn without_null(schema: &mut Value) {
    let Value::Object(map) = schema else {
        return;
    };
    if let Some(Value::Array(types)) = map.get_mut("type") {
        types.retain(|one| one != "null");
        if types.len() == 1 {
            let only = types.remove(0);
            map.insert("type".into(), only);
        }
    }
    if let Some(Value::Array(any)) = map.get_mut("anyOf") {
        any.retain(|one| one["type"] != "null");
        if any.len() == 1 {
            let only = any.remove(0);
            map.remove("anyOf");
            for (key, value) in only.as_object().into_iter().flatten() {
                map.entry(key).or_insert(value.clone());
            }
        }
    }
    if map.get("default") == Some(&Value::Null) {
        map.remove("default");
    }
}

/// A number or true/false without quotes is a text where a key takes a text, as in `PORT: 8080`.
/// With a pattern, only when one of them can match it.
fn bare_text(schema: &mut Value) {
    if schema["type"] != "string" || schema.get("enum").is_some() || schema.get("const").is_some() {
        return;
    }
    let pattern = schema.get("pattern").and_then(Value::as_str);
    let pattern = pattern.map(|text| Regex::new(text).expect("a pattern"));
    let takes = |words: &[&str]| {
        let pattern = pattern.as_ref();
        pattern.is_none_or(|pattern| words.iter().any(|word| pattern.is_match(word)))
    };
    let mut types = vec!["string"];
    types.extend(takes(&["1", "10", "0.9"]).then_some("number"));
    types.extend(takes(&["true"]).then_some("boolean"));
    if types.len() > 1 {
        schema["type"] = json!(types);
    }
}

/// The value that a key's comment gives as its normal one, as the `default` that an editor shows.
/// Where the comment has words for it, the empty value of the type would say something else.
fn normal_values(schema: &mut Value) {
    let Some(Value::Object(keys)) = schema.get_mut("properties") else {
        return;
    };
    for key in keys.values_mut().filter_map(Value::as_object_mut) {
        let comment = key.get("description").and_then(Value::as_str);
        match comment.and_then(comment::normal_value) {
            Some(Normal::Value(value)) => {
                key.insert("default".into(), value);
            }
            Some(Normal::Words) => {
                key.remove("default");
            }
            Some(Normal::Nothing) | None => {}
        }
    }
}

#[test]
fn the_committed_schemas_are_what_the_types_generate() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas");
    for file in File::ALL {
        let (name, now) = (name(file), generate(file));
        let path = folder.join(&name);
        if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
            let text = serde_json::to_string_pretty(&now).expect("a schema is JSON");
            std::fs::write(&path, format!("{text}\n")).expect("the schema is written");
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("the committed schema");
        let held: Value = serde_json::from_str(&text).expect("the committed schema is JSON");
        assert_eq!(*super::of(file), held, "{name} is what the program prints");
        // The whole schemas would hide the one line that says what to do.
        assert!(
            held == now,
            "{name} is stale. Run this test with FASTGATE_WRITE_GOLDEN=1 and read the diff"
        );
    }
}
