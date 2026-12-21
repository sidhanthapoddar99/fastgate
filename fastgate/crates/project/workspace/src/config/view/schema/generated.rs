//! The schemas as the config types generate them, and the check that the committed files are those.
//!
//! `FASTGATE_WRITE_GOLDEN=1` writes the files again after a deliberate change.

use super::{boundary_of, part_of, project_of, resource_of, take_property};
use crate::config::keys::global::GlobalFile;
use crate::config::keys::project::ProjectFile;
use serde_json::Value;

fn generate_project() -> Value {
    let mut project = clean(schemars::schema_for!(ProjectFile).to_value());
    // Only a start command can own a long-running child.
    let defs = &mut project["$defs"];
    defs["ResourceStart"] = defs["ResourceCommand"].clone();
    take_property(&mut defs["ResourceCommand"], "background");
    let resource = &mut defs["ResourceDef"];
    resource["properties"]["start"]["items"]["$ref"] = "#/$defs/ResourceStart".into();
    resource["if"] = serde_json::json!({"properties":{"start":{"contains":{
        "required":["background"],"properties":{"background":{"const":true}}
    }}}});
    resource["then"] =
        serde_json::json!({"required":["ready"],"properties":{"ready":{"minItems":1}}});
    resource["allOf"] = serde_json::json!([{
        "if":{"required":["copies"],"properties":{"copies":{"minimum":2}}},
        "then":{"required":["ready"],"properties":{"ready":{"minItems":1},"share":{"const":"per-worker"}}}
    },{
        "if":{"required":["release"]},
        "then":{"required":["prepare","ready"],"properties":{"prepare":{"minItems":1},"ready":{"minItems":1}}}
    }]);
    resource["dependentRequired"] = serde_json::json!({"max-copies":["release"]});
    project
}

fn generate_global() -> Value {
    clean(schemars::schema_for!(GlobalFile).to_value())
}

/// TOML has no null and the extra JSON refuses one, so a key that may be left out is not a key
/// that may be null: the schema drops every null its Rust `Option`s add.
fn clean(mut v: Value) -> Value {
    strip_null(&mut v);
    if let Some(debug_prop) = v
        .pointer_mut("/$defs/ProfileSection/properties/debug")
        .and_then(Value::as_object_mut)
    {
        debug_prop.insert("default".into(), Value::from(0));
    }
    v
}

fn strip_null(v: &mut Value) {
    match v {
        Value::Object(map) => {
            if let Some(Value::Array(types)) = map.get_mut("type") {
                types.retain(|t| t != "null");
                if types.len() == 1 {
                    let only = types.remove(0);
                    map.insert("type".into(), only);
                }
            }
            if let Some(Value::Array(any)) = map.get_mut("anyOf") {
                any.retain(|s| s.get("type").and_then(Value::as_str) != Some("null"));
                if any.len() == 1 {
                    let only = any.remove(0);
                    map.remove("anyOf");
                    if let Value::Object(inner) = only {
                        for (k, val) in inner {
                            map.entry(k).or_insert(val);
                        }
                    }
                }
            }
            if map.get("default") == Some(&Value::Null) {
                map.remove("default");
            }
            map.values_mut().for_each(strip_null);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_null),
        _ => {}
    }
}

#[test]
fn the_committed_schemas_are_what_the_types_generate() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas");
    for (name, now) in [
        ("fastgate.merged.schema.json", generate_project()),
        ("fastgate.schema.json", project_of(generate_project())),
        (
            "fastgate.boundary.schema.json",
            boundary_of(generate_project()),
        ),
        (
            "fastgate.resource.schema.json",
            resource_of(generate_project()),
        ),
        ("fastgate.fragment.schema.json", part_of(generate_project())),
        ("fastgate.global.schema.json", generate_global()),
    ] {
        let file = folder.join(name);
        if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
            let text = serde_json::to_string_pretty(&now).expect("a schema is JSON");
            std::fs::write(&file, format!("{text}\n")).expect("the schema is written");
        }
        let text = std::fs::read_to_string(&file).expect("the committed schema");
        assert_eq!(
            serde_json::from_str::<Value>(&text).expect("the committed schema is JSON"),
            now,
            "{name} is stale. Run this test with FASTGATE_WRITE_GOLDEN=1 and read the diff"
        );
    }
}

fn contains_null(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s == "null",
        Value::Array(items) => items.iter().any(contains_null),
        Value::Object(map) => map.values().any(contains_null),
        _ => false,
    }
}

#[test]
fn no_key_may_be_null() {
    let p = generate_project();
    assert!(!contains_null(&p), "{p:#}");
    let tier = &p["$defs"]["TargetDef"]["properties"]["tier"];
    assert_eq!(tier["$ref"], "#/$defs/Tier");
    assert!(!contains_null(&generate_global()));
}
