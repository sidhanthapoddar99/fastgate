//! JSON Schemas for the project file and the global config, generated from their types, so an
//! editor checks the same keys the loader reads.

use crate::keys::global::GlobalFile;
use crate::keys::project::ProjectFile;
use serde_json::Value;

/// The schema of `fast-gate.toml` and `fast-gate.extra.json`.
pub fn project() -> Value {
    clean(schemars::schema_for!(ProjectFile).to_value())
}

/// The schema of the global `config.toml`.
pub fn global() -> Value {
    clean(schemars::schema_for!(GlobalFile).to_value())
}

/// TOML has no null and the extra JSON refuses one, so a key that may be left out is not a key
/// that may be null: the schema drops every null its Rust `Option`s add.
fn clean(mut v: Value) -> Value {
    strip_null(&mut v);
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
