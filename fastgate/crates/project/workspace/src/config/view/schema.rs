//! JSON Schemas for the project file and the global config, generated from their types, so an
//! editor checks the same keys the loader reads.

use crate::config::keys::global::GlobalFile;
use crate::config::keys::project::ProjectFile;
use serde_json::Value;

/// The schema of `fastgate.toml` as the merged config must be: every required key, exactly one
/// action per rule and one edge kind per group.
pub fn project() -> Value {
    clean(schemars::schema_for!(ProjectFile).to_value())
}

/// The schema of an included file and of `fastgate.extra.json`: parts that merge into the
/// project file, so a key another layer may supply is never required here. A rule and a
/// skipped case are whole in the file that writes them, because they join and never merge, so each
/// keeps every rule of [`project`]. `project` is the project file's own, and the extra JSON may name its `$schema`.
pub fn fragment() -> Value {
    let mut v = project();
    if let Some(top) = v.as_object_mut() {
        top.remove("required");
        top.insert("title".into(), Value::from("fastgate.toml part"));
    }
    if let Some(props) = v.get_mut("properties").and_then(Value::as_object_mut) {
        props.remove("config-dir");
        props.remove("share");
        props.insert(
            "$schema".into(),
            serde_json::json!({"type": "string", "description": "The schema's URL or path, for editors."}),
        );
    }
    if let Some(defs) = v.get_mut("$defs").and_then(Value::as_object_mut) {
        if let Some(general_props) = defs
            .get_mut("GeneralSection")
            .and_then(|d| d.get_mut("properties"))
            .and_then(Value::as_object_mut)
        {
            general_props.remove("min-version");
            general_props.remove("id");
            general_props.remove("include");
        }
        for (name, def) in defs.iter_mut() {
            if name != "RuleDef"
                && name != "SkipDef"
                && let Some(def) = def.as_object_mut()
            {
                def.remove("required");
                def.remove("allOf");
                at_most_one(def);
            }
        }
    }
    v
}

/// A `oneOf` of required keys says "exactly one of these". A part may leave all of them to
/// another file, but merging never removes a key, so it still may not set two: the `oneOf`
/// becomes "not all of these". A `oneOf` of allowed values stays.
fn at_most_one(def: &mut serde_json::Map<String, Value>) {
    let Some(alts) = def.get("oneOf").and_then(Value::as_array) else {
        return;
    };
    let keys: Option<Vec<Value>> = alts
        .iter()
        .map(
            |a| match a.get("required").and_then(Value::as_array)?.as_slice() {
                [key] => Some(key.clone()),
                _ => None,
            },
        )
        .collect();
    if let Some(keys) = keys {
        def.remove("oneOf");
        def.insert("not".into(), serde_json::json!({ "required": keys }));
    }
}

/// The schema of the global `fastgate.toml`.
pub fn global() -> Value {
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let p = project();
        assert!(!contains_null(&p), "{p:#}");
        let tier = &p["$defs"]["TargetDef"]["properties"]["tier"];
        assert_eq!(tier["$ref"], "#/$defs/Tier");
        assert!(!contains_null(&global()));
    }
}
