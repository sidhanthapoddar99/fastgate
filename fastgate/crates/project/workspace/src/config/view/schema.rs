//! JSON Schemas for the project file and the global config, so an editor checks the same keys the
//! loader reads. The program carries the committed files and not the code that writes them, which
//! is larger. A test generates them from the types again and fails when a file is stale.

#[cfg(test)]
mod generated;

use serde_json::Value;

const PROJECT: &str = include_str!("../../../../../../schemas/fastgate.schema.json");
const GLOBAL: &str = include_str!("../../../../../../schemas/fastgate.global.schema.json");

/// The schema of `fastgate.toml` as the merged config must be: every required key, exactly one
/// action per rule and one edge kind per group.
pub fn project() -> Value {
    committed(PROJECT)
}

/// The schema of an included file and of `fastgate.extra.json`: parts that merge into the
/// project file, so a key another layer may supply is never required here. A rule and a
/// skipped case are whole in the file that writes them, because they join and never merge, so each
/// keeps every rule of [`project`]. `project` is the project file's own, and the extra JSON may name its `$schema`.
pub fn fragment() -> Value {
    part_of(project())
}

fn part_of(mut v: Value) -> Value {
    if let Some(top) = v.as_object_mut() {
        top.remove("required");
        top.remove("allOf");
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
    committed(GLOBAL)
}

fn committed(text: &str) -> Value {
    serde_json::from_str(text).expect("a test reads every committed schema as JSON")
}
